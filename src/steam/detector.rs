use crate::error::{LootRadarError, Result};
use crate::models::{FreeGame, Store};
use crate::retry::{is_transient_reqwest_error, with_exponential_backoff};
use chrono::Utc;
use reqwest::Client;
use scraper::{Html, Selector};
use serde::Deserialize;
use std::collections::HashMap;
use std::time::Duration;
use tracing::{debug, info, warn};

const STEAM_SEARCH_URL: &str =
    "https://store.steampowered.com/search/results/?query&maxprice=free&specials=1&cc=US&l=english&infinite=1";
const STEAM_APPDETAILS_URL: &str = "https://store.steampowered.com/api/appdetails";

/// Detector de juegos 100% gratis (Free-to-Keep, no F2P permanentes) en Steam
/// con resolución automática de `subID` para reclamo vía `addfreelicense`.
#[derive(Debug, Clone)]
pub struct SteamDetector {
    client: Client,
}

impl SteamDetector {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    /// Busca juegos con 100% de descuento en Steam y resuelve su `subID`.
    pub async fn fetch_free_games(&self) -> Result<Vec<FreeGame>> {
        debug!(url = STEAM_SEARCH_URL, "Consultando catálogo de ofertas 100% en Steam");
        let search_resp: SteamSearchResponse = with_exponential_backoff(
            "steam_search",
            3,
            Duration::from_secs(1),
            is_transient_reqwest_error,
            || async {
                self.client
                    .get(STEAM_SEARCH_URL)
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await
            },
        )
        .await?;

        let candidates = parse_search_html(&search_resp.results_html);
        debug!(count = candidates.len(), "Candidatos encontrados en búsqueda de Steam");

        let mut games = Vec::new();
        for candidate in candidates {
            match self.verify_and_resolve(candidate).await {
                Ok(Some(game)) => games.push(game),
                Ok(None) => {}
                Err(err) => {
                    warn!(error = %err, "No se pudo procesar candidato de Steam");
                }
            }
        }

        info!(count = games.len(), "Juegos Free-to-Keep detectados en Steam");
        Ok(games)
    }

    async fn verify_and_resolve(&self, candidate: SearchCandidate) -> Result<Option<FreeGame>> {
        let Some(app_id) = candidate.app_id.clone() else {
            // Si la búsqueda devolvió directamente un package/sub sin app_id, lo aceptamos si tiene -100%.
            if let Some(sub_id) = candidate.package_id {
                return Ok(Some(FreeGame {
                    id: format!("steam:sub:{sub_id}"),
                    store: Store::Steam,
                    title: candidate.title,
                    url: candidate.url,
                    app_id: None,
                    sub_id: Some(sub_id),
                    is_dlc: false,
                    original_price: None,
                    ends_at: None,
                    detected_at: Utc::now(),
                }));
            }
            return Ok(None);
        };

        let details = self.fetch_app_details(&app_id).await?;
        let Some(data) = details else {
            return Ok(None);
        };

        if let Some(kind) = data.app_type.as_deref() {
            if matches!(kind, "demo" | "advertising" | "video" | "series" | "episode") {
                debug!(app_id = %app_id, kind = %kind, "Descartado por tipo no reclamable");
                return Ok(None);
            }
        }

        // Steam marca `is_free: true` en juegos de pago cuando tienen un paquete promocional gratuito
        // temporal, y a veces deja `price_overview.final` con el precio original mientras pone
        // `discount_percent: 100`, `final_formatted: "Free"` y un sub con `is_free_license: true`.
        let has_free_promo_sub = data.package_groups.iter().flat_map(|g| &g.subs).any(|sub| {
            sub.is_free_license && sub.price_in_cents_with_discount == Some(0)
        });

        let Some(price) = data.price_overview.as_ref() else {
            return Ok(None);
        };

        let is_free_final = price.final_price == 0
            || has_free_promo_sub
            || price
                .final_formatted
                .as_deref()
                .is_some_and(|f| f.eq_ignore_ascii_case("free") || f.contains("0.00"));

        let is_100_off_promo = price.discount_percent == 100 && price.initial > 0 && is_free_final;

        if !is_100_off_promo {
            debug!(
                app_id = %app_id,
                is_free = data.is_free,
                discount = price.discount_percent,
                final_price = price.final_price,
                "Descartado: no es 100% descuento Free-to-Keep"
            );
            return Ok(None);
        }

        let mut sub_id = candidate
            .package_id
            .or_else(|| extract_sub_id_from_appdetails(&data));

        if sub_id.is_none() {
            sub_id = self.scrape_sub_id_from_store_page(&app_id).await?;
        }

        let Some(resolved_sub_id) = sub_id else {
            return Err(LootRadarError::SteamSubIdNotFound { app_id });
        };

        let original_price = price
            .initial_formatted
            .clone()
            .filter(|s| !s.is_empty());

        let is_dlc = data.app_type.as_deref() == Some("dlc");

        Ok(Some(FreeGame {
            id: format!("steam:{app_id}"),
            store: Store::Steam,
            title: data.name,
            url: format!("https://store.steampowered.com/app/{app_id}/"),
            app_id: Some(app_id),
            sub_id: Some(resolved_sub_id),
            is_dlc,
            original_price,
            ends_at: None,
            detected_at: Utc::now(),
        }))
    }

    async fn fetch_app_details(&self, app_id: &str) -> Result<Option<AppDetailsData>> {
        let url = format!("{STEAM_APPDETAILS_URL}?appids={app_id}&cc=US&l=english");
        let resp: HashMap<String, AppDetailsEntry> = self
            .client
            .get(&url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;

        Ok(resp
            .into_values()
            .next()
            .filter(|entry| entry.success)
            .and_then(|entry| entry.data))
    }

    /// Si `appdetails` no expone el `subID` gratuito, consulta la página HTML de la tienda
    /// y extrae el `subid` del bloque de compra gratuita.
    async fn scrape_sub_id_from_store_page(&self, app_id: &str) -> Result<Option<String>> {
        let url = format!("https://store.steampowered.com/app/{app_id}/?cc=US&l=english");
        let html = self
            .client
            .get(&url)
            .header(
                reqwest::header::COOKIE,
                "birthtime=568022401; lastagecheckage=1-0-1988; wants_mature_content=1",
            )
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;

        Ok(extract_sub_id_from_store_html(&html))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SearchCandidate {
    pub app_id: Option<String>,
    pub package_id: Option<String>,
    pub title: String,
    pub url: String,
}

/// Parsea `results_html` de Steam Search y extrae filas con descuento `-100%`.
pub(crate) fn parse_search_html(html: &str) -> Vec<SearchCandidate> {
    let fragment = Html::parse_fragment(html);
    let Ok(row_sel) = Selector::parse("a.search_result_row") else {
        return Vec::new();
    };
    let Ok(title_sel) = Selector::parse("span.title") else {
        return Vec::new();
    };
    let Ok(discount_sel) = Selector::parse("div.discount_pct") else {
        return Vec::new();
    };

    let mut candidates = Vec::new();
    for row in fragment.select(&row_sel) {
        let discount_text = row
            .select(&discount_sel)
            .next()
            .map(|n| n.text().collect::<String>())
            .unwrap_or_default();

        if !discount_text.contains("-100%") {
            continue;
        }

        let title = row
            .select(&title_sel)
            .next()
            .map(|n| n.text().collect::<String>().trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Steam Free Game".to_string());

        let url = row
            .value()
            .attr("href")
            .unwrap_or("https://store.steampowered.com/")
            .split('?')
            .next()
            .unwrap_or("https://store.steampowered.com/")
            .to_string();

        let app_id = row
            .value()
            .attr("data-ds-appid")
            .and_then(|raw| raw.split(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            .map(ToString::to_string);

        let package_id = row
            .value()
            .attr("data-ds-packageid")
            .and_then(|raw| raw.split(',').next())
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
            .map(ToString::to_string);

        if app_id.is_some() || package_id.is_some() {
            candidates.push(SearchCandidate {
                app_id,
                package_id,
                title,
                url,
            });
        }
    }

    candidates
}

fn extract_sub_id_from_appdetails(data: &AppDetailsData) -> Option<String> {
    // Prioridad 1: `package_groups[].subs[]` donde `percent_savings_text` sea "-100%" o `price_in_cents_with_discount == 0`.
    for group in &data.package_groups {
        for sub in &group.subs {
            if sub.is_free_license || sub.price_in_cents_with_discount == Some(0) {
                return Some(sub.packageid.to_string());
            }
        }
    }

    // Prioridad 2: primer package asociado en `packages`.
    data.packages.first().map(ToString::to_string)
}

/// Extrae `subID` desde la página HTML de tienda de Steam buscando `input[name="subid"]`
/// o llamadas JS `AddFreeLicense(<subid>`.
pub(crate) fn extract_sub_id_from_store_html(html: &str) -> Option<String> {
    let document = Html::parse_document(html);

    if let Ok(input_sel) = Selector::parse(r#"input[name="subid"]"#) {
        for el in document.select(&input_sel) {
            if let Some(val) = el.value().attr("value").map(str::trim) {
                if !val.is_empty() && val.chars().all(|c| c.is_ascii_digit()) {
                    return Some(val.to_string());
                }
            }
        }
    }

    // Fallback: buscar `AddFreeLicense( 123456` en enlaces/botones del DOM.
    if let Ok(link_sel) = Selector::parse(r#"a[href*="AddFreeLicense"], a[onclick*="AddFreeLicense"]"#) {
        for el in document.select(&link_sel) {
            for attr in [el.value().attr("href"), el.value().attr("onclick")]
                .into_iter()
                .flatten()
            {
                if let Some(digits) = extract_digits_after(attr, "AddFreeLicense(") {
                    return Some(digits);
                }
            }
        }
    }

    None
}

fn extract_digits_after(haystack: &str, marker: &str) -> Option<String> {
    let idx = haystack.find(marker)?;
    let rest = haystack[idx + marker.len()..].trim_start();
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        None
    } else {
        Some(digits)
    }
}

#[derive(Debug, Deserialize)]
struct SteamSearchResponse {
    #[serde(default)]
    results_html: String,
}

#[derive(Debug, Deserialize)]
struct AppDetailsEntry {
    success: bool,
    data: Option<AppDetailsData>,
}

#[derive(Debug, Deserialize)]
struct AppDetailsData {
    name: String,
    #[serde(rename = "type")]
    app_type: Option<String>,
    #[serde(default)]
    is_free: bool,
    price_overview: Option<PriceOverview>,
    #[serde(default)]
    packages: Vec<u64>,
    #[serde(default)]
    package_groups: Vec<PackageGroup>,
}

#[derive(Debug, Deserialize)]
struct PriceOverview {
    initial: i64,
    #[serde(rename = "final")]
    final_price: i64,
    discount_percent: i32,
    initial_formatted: Option<String>,
    final_formatted: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PackageGroup {
    #[serde(default)]
    subs: Vec<PackageSub>,
}

#[derive(Debug, Deserialize)]
struct PackageSub {
    packageid: u64,
    #[serde(default)]
    is_free_license: bool,
    price_in_cents_with_discount: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_search_html_and_filters_only_100_percent_off() {
        let html = r#"
            <a href="https://store.steampowered.com/app/111111/Free_Keep/?snr=1"
               class="search_result_row"
               data-ds-appid="111111">
                <span class="title">Free Keep Game</span>
                <div class="discount_pct">-100%</div>
            </a>
            <a href="https://store.steampowered.com/app/222222/Half_Off/?snr=1"
               class="search_result_row"
               data-ds-appid="222222">
                <span class="title">Half Off Game</span>
                <div class="discount_pct">-50%</div>
            </a>
        "#;

        let candidates = parse_search_html(html);
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].app_id.as_deref(), Some("111111"));
        assert_eq!(candidates[0].title, "Free Keep Game");
    }

    #[test]
    fn extracts_sub_id_from_store_html_input_or_onclick() {
        let html_input = r#"
            <form action="https://store.steampowered.com/checkout/addfreelicense" method="post">
                <input type="hidden" name="subid" value="987654" />
            </form>
        "#;
        assert_eq!(
            extract_sub_id_from_store_html(html_input).as_deref(),
            Some("987654")
        );

        let html_onclick = r#"
            <a href="javascript:AddFreeLicense( 555333, 'Free' )">Add to Account</a>
        "#;
        assert_eq!(
            extract_sub_id_from_store_html(html_onclick).as_deref(),
            Some("555333")
        );
    }

    #[test]
    fn accepts_limited_free_promo_even_when_steam_sets_is_free_and_nonzero_final() {
        let json = r#"{
            "5711280": {
                "success": true,
                "data": {
                    "name": "Vampire Party",
                    "type": "game",
                    "is_free": true,
                    "price_overview": {
                        "initial": 199,
                        "final": 199,
                        "discount_percent": 100,
                        "initial_formatted": "$1.99",
                        "final_formatted": "Free"
                    },
                    "packages": [2031830, 1966182],
                    "package_groups": [{
                        "subs": [{
                            "packageid": 2031830,
                            "is_free_license": true,
                            "price_in_cents_with_discount": 0
                        }]
                    }]
                }
            }
        }"#;
        let parsed: HashMap<String, AppDetailsEntry> =
            serde_json::from_str(json).expect("valid appdetails");
        let data = parsed.into_values().next().unwrap().data.unwrap();
        let price = data.price_overview.as_ref().unwrap();
        let has_free_promo_sub = data
            .package_groups
            .iter()
            .flat_map(|g| &g.subs)
            .any(|s| s.is_free_license && s.price_in_cents_with_discount == Some(0));
        assert!(has_free_promo_sub);
        assert_eq!(price.discount_percent, 100);
        assert_eq!(extract_sub_id_from_appdetails(&data).as_deref(), Some("2031830"));
    }
}
