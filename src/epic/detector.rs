use crate::error::Result;
use crate::models::{FreeGame, Store};
use crate::retry::{is_transient_reqwest_error, with_exponential_backoff};
use chrono::{DateTime, Utc};
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;
use tracing::{debug, info};

const EPIC_FREE_GAMES_URL: &str =
    "https://store-site-backend-static-ipv4.ak.epicgames.com/freeGamesPromotions?locale=en-US&country=US&allowCountries=US";

/// Promoción próxima a activarse en Epic Games Store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpcomingEpicGame {
    pub title: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: Option<DateTime<Utc>>,
    pub url: String,
}

/// Detector de promociones 100% gratis (Free-to-Keep) en Epic Games Store.
#[derive(Debug, Clone)]
pub struct EpicDetector {
    client: Client,
    endpoint: String,
}

impl EpicDetector {
    pub fn new(client: Client) -> Self {
        Self {
            client,
            endpoint: EPIC_FREE_GAMES_URL.to_string(),
        }
    }

    /// Consulta la API de Epic Games y devuelve únicamente los juegos Free-to-Keep activos ahora mismo.
    pub async fn fetch_free_games(&self) -> Result<Vec<FreeGame>> {
        debug!(url = %self.endpoint, "Consultando Epic Games freeGamesPromotions");
        let payload: EpicResponse = with_exponential_backoff(
            "epic_free_games",
            3,
            Duration::from_secs(1),
            is_transient_reqwest_error,
            || async {
                self.client
                    .get(&self.endpoint)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await
            },
        )
        .await?;

        let now = Utc::now();
        let games = parse_epic_elements(&payload, now);
        info!(count = games.len(), "Juegos Free-to-Keep detectados en Epic Games");
        Ok(games)
    }

    /// Consulta las próximas promociones gratuitas anunciadas en Epic Games Store.
    pub async fn fetch_upcoming_games(&self) -> Result<Vec<UpcomingEpicGame>> {
        let payload: EpicResponse = self
            .client
            .get(&self.endpoint)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        Ok(parse_upcoming_epic_elements(&payload, Utc::now()))
    }
}

pub(crate) fn parse_upcoming_epic_elements(
    payload: &EpicResponse,
    now: DateTime<Utc>,
) -> Vec<UpcomingEpicGame> {
    let elements = payload
        .data
        .as_ref()
        .and_then(|d| d.catalog.as_ref())
        .and_then(|c| c.search_store.as_ref())
        .map(|s| s.elements.as_slice())
        .unwrap_or(&[]);

    let mut upcoming = Vec::new();
    for el in elements {
        let Some(promos) = el.promotions.as_ref() else {
            continue;
        };

        for group in &promos.upcoming_promotional_offers {
            for offer in &group.promotional_offers {
                if let Some(start) = offer.start_date {
                    if start > now {
                        upcoming.push(UpcomingEpicGame {
                            title: el.title.clone(),
                            starts_at: start,
                            ends_at: offer.end_date,
                            url: resolve_epic_url(el),
                        });
                        break;
                    }
                }
            }
        }
    }
    upcoming
}

/// Filtra estrictamente elementos Free-to-Keep activos en `now`, excluyendo Free-to-Play permanentes
/// y ofertas futuras (`upcomingPromotionalOffers`).
pub(crate) fn parse_epic_elements(payload: &EpicResponse, now: DateTime<Utc>) -> Vec<FreeGame> {
    let elements = payload
        .data
        .as_ref()
        .and_then(|d| d.catalog.as_ref())
        .and_then(|c| c.search_store.as_ref())
        .map(|s| s.elements.as_slice())
        .unwrap_or(&[]);

    let mut result = Vec::new();
    let mut seen_ids = HashSet::new();

    for el in elements {
        if !seen_ids.insert(el.id.as_str()) {
            continue;
        }
        let Some(price) = el.price.as_ref().and_then(|p| p.total_price.as_ref()) else {
            continue;
        };

        // Filtro estricto: el precio actual debe ser 0 y debe existir una promoción activa
        // con ventana [startDate, endDate] (los F2P permanentes no tienen promotionalOffers activas).
        if price.discount_price != 0 {
            continue;
        }

        // Debe tener una promoción activa en el instante `now`.
        let active_offer = el
            .promotions
            .as_ref()
            .into_iter()
            .flat_map(|p| p.promotional_offers.iter())
            .flat_map(|group| group.promotional_offers.iter())
            .find(|offer| is_offer_active(offer, now));

        let Some(offer) = active_offer else {
            continue;
        };

        let url = resolve_epic_url(el);
        let original_price = price
            .fmt_price
            .as_ref()
            .and_then(|fmt| fmt.original_price.clone())
            .filter(|s| !s.is_empty());

        result.push(FreeGame {
            id: format!("epic:{}", el.id),
            store: Store::Epic,
            title: el.title.clone(),
            url,
            app_id: Some(el.id.clone()),
            sub_id: None,
            is_dlc: false,
            original_price,
            ends_at: offer.end_date,
            detected_at: now,
        });
    }

    result
}

fn is_offer_active(offer: &PromotionalOffer, now: DateTime<Utc>) -> bool {
    let valid_window = match (offer.start_date, offer.end_date) {
        (Some(start), Some(end)) => start <= now && now <= end,
        _ => false,
    };

    if !valid_window {
        return false;
    }

    // En la API de Epic, `discountPercentage: 0` indica que el precio final es 0% del original.
    // Aceptamos 0 o 100 por resiliencia ante posibles cambios de convención, siempre junto a discount_price == 0.
    match offer.discount_setting.as_ref().and_then(|d| d.discount_percentage) {
        Some(pct) => pct == 0 || pct == 100,
        None => true,
    }
}

fn resolve_epic_url(el: &EpicElement) -> String {
    let catalog_slug = el
        .catalog_ns
        .as_ref()
        .and_then(|ns| {
            ns.mappings
                .iter()
                .find(|m| m.page_type.as_deref() == Some("productHome"))
                .or_else(|| ns.mappings.first())
        })
        .and_then(|m| m.page_slug.as_deref());

    let offer_slug = el
        .offer_mappings
        .iter()
        .find(|m| m.page_type.as_deref() == Some("productHome"))
        .or_else(|| el.offer_mappings.first())
        .and_then(|m| m.page_slug.as_deref());

    let fallback_slug = el
        .product_slug
        .as_deref()
        .map(|s| s.trim_end_matches("/home"))
        .or(el.url_slug.as_deref());

    let slug = catalog_slug
        .or(offer_slug)
        .or(fallback_slug)
        .filter(|s| !s.is_empty() && *s != "[]");

    match slug {
        Some(s) => format!("https://store.epicgames.com/p/{}", s.trim_start_matches('/')),
        None => "https://store.epicgames.com/free-games".to_string(),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct EpicResponse {
    data: Option<EpicData>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EpicData {
    catalog: Option<EpicCatalog>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpicCatalog {
    search_store: Option<EpicSearchStore>,
}

#[derive(Debug, Deserialize)]
struct EpicSearchStore {
    #[serde(default)]
    elements: Vec<EpicElement>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpicElement {
    id: String,
    title: String,
    product_slug: Option<String>,
    url_slug: Option<String>,
    #[serde(default)]
    offer_mappings: Vec<EpicMapping>,
    catalog_ns: Option<EpicCatalogNs>,
    price: Option<EpicPrice>,
    promotions: Option<EpicPromotions>,
}

#[derive(Debug, Deserialize)]
struct EpicCatalogNs {
    #[serde(default)]
    mappings: Vec<EpicMapping>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpicMapping {
    page_slug: Option<String>,
    page_type: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpicPrice {
    total_price: Option<EpicTotalPrice>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpicTotalPrice {
    discount_price: i64,
    fmt_price: Option<EpicFmtPrice>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpicFmtPrice {
    original_price: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct EpicPromotions {
    #[serde(default)]
    promotional_offers: Vec<PromotionalOfferGroup>,
    #[serde(default)]
    upcoming_promotional_offers: Vec<PromotionalOfferGroup>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromotionalOfferGroup {
    #[serde(default)]
    promotional_offers: Vec<PromotionalOffer>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PromotionalOffer {
    start_date: Option<DateTime<Utc>>,
    end_date: Option<DateTime<Utc>>,
    discount_setting: Option<DiscountSetting>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscountSetting {
    discount_percentage: Option<i32>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn filters_out_permanent_f2p_and_keeps_active_free_to_keep() {
        let json = r#"{
            "data": {
                "Catalog": {
                    "searchStore": {
                        "elements": [
                            {
                                "id": "free-to-keep-1",
                                "title": "Awesome Paid Game",
                                "catalogNs": {
                                    "mappings": [
                                        { "pageSlug": "awesome-paid-game", "pageType": "productHome" }
                                    ]
                                },
                                "price": {
                                    "totalPrice": {
                                        "discountPrice": 0,
                                        "originalPrice": 1999,
                                        "fmtPrice": { "originalPrice": "$19.99" }
                                    }
                                },
                                "promotions": {
                                    "promotionalOffers": [{
                                        "promotionalOffers": [{
                                            "startDate": "2026-12-10T16:00:00.000Z",
                                            "endDate": "2026-12-17T16:00:00.000Z",
                                            "discountSetting": { "discountPercentage": 0 }
                                        }]
                                    }]
                                }
                            },
                            {
                                "id": "permanent-f2p",
                                "title": "Permanent F2P",
                                "price": {
                                    "totalPrice": {
                                        "discountPrice": 0,
                                        "originalPrice": 0
                                    }
                                },
                                "promotions": null
                            },
                            {
                                "id": "upcoming-free",
                                "title": "Upcoming Game",
                                "price": {
                                    "totalPrice": {
                                        "discountPrice": 1999,
                                        "originalPrice": 1999
                                    }
                                },
                                "promotions": null
                            }
                        ]
                    }
                }
            }
        }"#;

        let payload: EpicResponse = serde_json::from_str(json).expect("valid epic json");
        let now = Utc.with_ymd_and_hms(2026, 12, 15, 18, 0, 0).unwrap();
        let games = parse_epic_elements(&payload, now);

        assert_eq!(games.len(), 1);
        assert_eq!(games[0].id, "epic:free-to-keep-1");
        assert_eq!(games[0].title, "Awesome Paid Game");
        assert_eq!(
            games[0].url,
            "https://store.epicgames.com/p/awesome-paid-game"
        );
        assert_eq!(games[0].original_price.as_deref(), Some("$19.99"));
    }

    #[test]
    fn detects_active_bundle_even_when_original_price_is_zero() {
        let json = r#"{
            "data": {
                "Catalog": {
                    "searchStore": {
                        "elements": [
                            {
                                "id": "skull-and-bones",
                                "title": "Skull and Bones Deluxe Edition",
                                "urlSlug": "skull-and-bones",
                                "price": {
                                    "totalPrice": {
                                        "discountPrice": 0,
                                        "originalPrice": 0
                                    }
                                },
                                "promotions": {
                                    "promotionalOffers": [{
                                        "promotionalOffers": [{
                                            "startDate": "2026-12-10T16:00:00.000Z",
                                            "endDate": "2026-12-17T16:00:00.000Z",
                                            "discountSetting": { "discountPercentage": 0 }
                                        }]
                                    }]
                                }
                            }
                        ]
                    }
                }
            }
        }"#;

        let payload: EpicResponse = serde_json::from_str(json).expect("valid epic json");
        let now = Utc.with_ymd_and_hms(2026, 12, 15, 18, 0, 0).unwrap();
        let games = parse_epic_elements(&payload, now);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].title, "Skull and Bones Deluxe Edition");
    }
}
