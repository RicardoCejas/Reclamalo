use crate::error::Result;
use crate::models::{FreeGame, Store};
use crate::retry::{is_transient_reqwest_error, with_exponential_backoff};
use chrono::Utc;
use reqwest::Client;
use scraper::{Html, Selector};
use serde::Deserialize;
use std::collections::HashSet;
use std::time::Duration;
use tracing::{debug, info, warn};

const GOG_HOME_URL: &str = "https://www.gog.com/en";
const GOG_CATALOG_FREE_URL: &str = "https://catalog.gog.com/v1/catalog?limit=48&discounted=eq:true&price=between:0,0&order=desc:trending&productType=in:game,pack,dlc,extras";

/// Detector de juegos 100% gratis (giveaways y ofertas temporales al 100%) en GOG.com.
/// Opera 100% vía HTTP sin levantar navegador.
#[derive(Debug, Clone)]
pub struct GogDetector {
    client: Client,
}

impl GogDetector {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    /// Consulta el banner de giveaway en `gog.com/en` y el catálogo JSON con descuento al 100%.
    pub async fn fetch_free_games(&self) -> Result<Vec<FreeGame>> {
        let mut games = Vec::new();
        let mut seen_ids = HashSet::new();

        match self.fetch_home_giveaway().await {
            Ok(Some(giveaway)) => {
                if seen_ids.insert(giveaway.id.clone()) {
                    games.push(giveaway);
                }
            }
            Ok(None) => {}
            Err(err) => {
                warn!(error = %err, "No se pudo consultar el banner de giveaway de GOG");
            }
        }

        match self.fetch_catalog_discounted_free().await {
            Ok(catalog_games) => {
                for game in catalog_games {
                    if seen_ids.insert(game.id.clone()) {
                        games.push(game);
                    }
                }
            }
            Err(err) => {
                warn!(error = %err, "No se pudo consultar el catálogo JSON de GOG");
            }
        }

        info!(count = games.len(), "Juegos Free-to-Keep detectados en GOG");
        Ok(games)
    }

    async fn fetch_home_giveaway(&self) -> Result<Option<FreeGame>> {
        debug!(url = GOG_HOME_URL, "Consultando banner de giveaway en GOG");
        let html = with_exponential_backoff(
            "gog_home_giveaway",
            3,
            Duration::from_secs(1),
            is_transient_reqwest_error,
            || async {
                self.client
                    .get(GOG_HOME_URL)
                    .send()
                    .await?
                    .error_for_status()?
                    .text()
                    .await
            },
        )
        .await?;

        Ok(parse_gog_giveaway_html(&html))
    }

    async fn fetch_catalog_discounted_free(&self) -> Result<Vec<FreeGame>> {
        debug!(url = GOG_CATALOG_FREE_URL, "Consultando catálogo 100% descuento en GOG");
        let payload: GogCatalogResponse = with_exponential_backoff(
            "gog_catalog_free",
            3,
            Duration::from_secs(1),
            is_transient_reqwest_error,
            || async {
                self.client
                    .get(GOG_CATALOG_FREE_URL)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await
            },
        )
        .await?;

        Ok(parse_gog_catalog(&payload))
    }
}

/// Extrae el giveaway activo desde el HTML de `gog.com/en` usando los selectores de `#giveaway`.
pub(crate) fn parse_gog_giveaway_html(html: &str) -> Option<FreeGame> {
    let document = Html::parse_document(html);
    let selectors = [
        "#giveaway .giveaway__overlay-link",
        "a.giveaway__overlay-link",
        r#"a[selenium-id="giveawayOverlayLink"]"#,
    ];

    for sel_str in selectors {
        let Ok(sel) = Selector::parse(sel_str) else {
            continue;
        };
        if let Some(el) = document.select(&sel).next() {
            let href = el.value().attr("href").unwrap_or("").trim();
            if href.is_empty() {
                continue;
            }
            let slug = href
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("giveaway")
                .split('?')
                .next()
                .unwrap_or("giveaway");

            let title = slug
                .replace(['_', '-'], " ")
                .split_whitespace()
                .map(capitalize_word)
                .collect::<Vec<_>>()
                .join(" ");

            let url = if href.starts_with("http") {
                href.to_string()
            } else {
                format!("https://www.gog.com{}", if href.starts_with('/') { "" } else { "/" })
                    + href
            };

            return Some(FreeGame {
                id: format!("gog:giveaway:{slug}"),
                store: Store::Gog,
                title: if title.is_empty() {
                    "GOG Giveaway".to_string()
                } else {
                    title
                },
                url,
                app_id: Some(slug.to_string()),
                sub_id: None,
                is_dlc: false,
                original_price: None,
                ends_at: None,
                detected_at: Utc::now(),
            });
        }
    }

    None
}

/// Filtra productos del catálogo JSON de GOG que tienen precio original > 0 y precio final == 0.
pub(crate) fn parse_gog_catalog(payload: &GogCatalogResponse) -> Vec<FreeGame> {
    let now = Utc::now();
    let mut games = Vec::new();

    for prod in &payload.products {
        let Some(price) = prod.price.as_ref() else {
            continue;
        };
        let final_amount = price
            .final_money
            .as_ref()
            .and_then(|m| m.amount.as_deref())
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(1.0);
        let base_amount = price
            .base_money
            .as_ref()
            .and_then(|m| m.amount.as_deref())
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0);

        if final_amount > 0.0 || base_amount <= 0.0 {
            continue;
        }

        let slug = prod.slug.as_deref().unwrap_or(&prod.id);
        let url = prod
            .store_link
            .as_deref()
            .map(|l| {
                if l.starts_with("http") {
                    l.to_string()
                } else {
                    format!("https://www.gog.com{l}")
                }
            })
            .unwrap_or_else(|| format!("https://www.gog.com/en/game/{slug}"));

        let original_price = price
            .base_money
            .as_ref()
            .and_then(|m| m.amount.as_ref())
            .map(|amt| {
                let currency = price
                    .base_money
                    .as_ref()
                    .and_then(|m| m.currency.as_deref())
                    .unwrap_or("USD");
                format!("{amt} {currency}")
            });

        games.push(FreeGame {
            id: format!("gog:{}", prod.id),
            store: Store::Gog,
            title: prod.title.clone(),
            url,
            app_id: Some(prod.id.clone()),
            sub_id: None,
            is_dlc: false,
            original_price,
            ends_at: None,
            detected_at: now,
        });
    }

    games
}

fn capitalize_word(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct GogCatalogResponse {
    #[serde(default)]
    products: Vec<GogCatalogProduct>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GogCatalogProduct {
    id: String,
    title: String,
    slug: Option<String>,
    store_link: Option<String>,
    price: Option<GogPrice>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct GogPrice {
    base_money: Option<GogMoney>,
    final_money: Option<GogMoney>,
}

#[derive(Debug, Deserialize)]
struct GogMoney {
    amount: Option<String>,
    currency: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gog_giveaway_banner_html() {
        let html = r#"
            <section id="giveaway">
                <a class="giveaway__overlay-link" href="/en/game/the_whispering_valley">Claim</a>
            </section>
        "#;
        let game = parse_gog_giveaway_html(html).expect("should detect giveaway");
        assert_eq!(game.id, "gog:giveaway:the_whispering_valley");
        assert_eq!(game.title, "The Whispering Valley");
        assert_eq!(
            game.url,
            "https://www.gog.com/en/game/the_whispering_valley"
        );
    }

    #[test]
    fn filters_gog_catalog_only_100_percent_discounted() {
        let json = r#"{
            "products": [
                {
                    "id": "1001",
                    "title": "Paid Now Free",
                    "slug": "paid_now_free",
                    "storeLink": "/en/game/paid_now_free",
                    "price": {
                        "baseMoney": { "amount": "14.99", "currency": "USD" },
                        "finalMoney": { "amount": "0.00", "currency": "USD" }
                    }
                },
                {
                    "id": "1002",
                    "title": "Permanent Freebie",
                    "slug": "permanent_freebie",
                    "price": {
                        "baseMoney": { "amount": "0.00", "currency": "USD" },
                        "finalMoney": { "amount": "0.00", "currency": "USD" }
                    }
                }
            ]
        }"#;

        let payload: GogCatalogResponse = serde_json::from_str(json).expect("valid gog catalog json");
        let games = parse_gog_catalog(&payload);
        assert_eq!(games.len(), 1);
        assert_eq!(games[0].id, "gog:1001");
        assert_eq!(games[0].original_price.as_deref(), Some("14.99 USD"));
    }
}
