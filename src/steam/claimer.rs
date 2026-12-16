use crate::error::{LootRadarError, Result};
use crate::models::{FreeGame, OwnedLibrary, SteamCredentials};
use crate::retry::{is_transient_reqwest_error, with_exponential_backoff};
use reqwest::header::{COOKIE, ORIGIN, REFERER};
use reqwest::Client;
use serde::Deserialize;
use std::time::Duration;
use tracing::{debug, info};

/// Resultado del intento de reclamo automático en Steam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimOutcome {
    Claimed,
    AlreadyOwned,
}

/// Reclamador automático de licencias gratuitas en Steam vía `POST /freelicense/addfreelicense/{subID}`.
#[derive(Debug, Clone)]
pub struct SteamClaimer {
    client: Client,
}

impl SteamClaimer {
    pub fn new(client: Client) -> Self {
        Self { client }
    }

    /// Obtiene `rgOwnedApps` y `rgOwnedPackages` desde `dynamicstore/userdata/` para pre-filtrar
    /// juegos ya presentes en la biblioteca antes de intentar reclamarlos (patrón `FreePackages`).
    pub async fn fetch_owned_library(&self, creds: &SteamCredentials) -> Result<OwnedLibrary> {
        let data: UserDataResponse = with_exponential_backoff(
            "steam_userdata",
            3,
            Duration::from_secs(1),
            is_transient_reqwest_error,
            || async {
                self.client
                    .get("https://store.steampowered.com/dynamicstore/userdata/")
                    .header(COOKIE, creds.to_cookie_header())
                    .send()
                    .await?
                    .error_for_status()?
                    .json()
                    .await
            },
        )
        .await?;

        Ok(OwnedLibrary {
            owned_apps: data.rg_owned_apps.into_iter().collect(),
            owned_packages: data.rg_owned_packages.into_iter().collect(),
        })
    }

    /// Verifica si las cookies almacenadas corresponden a una sesión activa en Steam.
    pub async fn verify_session(&self, creds: &SteamCredentials) -> Result<bool> {
        let resp = self
            .client
            .get("https://store.steampowered.com/dynamicstore/userdata/")
            .header(COOKIE, creds.to_cookie_header())
            .send()
            .await?
            .error_for_status()?;

        let data: UserDataResponse = resp.json().await?;
        // Steam devuelve rgOwnedApps/rgWishlist poblados o vacío; si `rgOwnedApps` existe o hay cuenta,
        // comprobamos adicionalmente la página de cuenta si es necesario.
        debug!(
            owned_apps = data.rg_owned_apps.len(),
            owned_packages = data.rg_owned_packages.len(),
            "Verificación de sesión Steam"
        );

        if !data.rg_owned_apps.is_empty() || !data.rg_owned_packages.is_empty() {
            return Ok(true);
        }

        // Cuenta nueva sin juegos aún: verificar que /account/ no redirija a /login/.
        let account_resp = self
            .client
            .get("https://store.steampowered.com/account/")
            .header(COOKIE, creds.to_cookie_header())
            .send()
            .await?;

        let final_url = account_resp.url().as_str().to_string();
        Ok(!final_url.contains("/login"))
    }

    /// Reclama un juego gratuito en Steam enviando `POST /freelicense/addfreelicense/{subID}`.
    pub async fn claim_game(
        &self,
        game: &FreeGame,
        creds: &SteamCredentials,
    ) -> Result<ClaimOutcome> {
        let sub_id = game.sub_id.as_deref().ok_or_else(|| {
            LootRadarError::SteamClaimFailed {
                sub_id: "desconocido".to_string(),
                reason: "El juego no tiene subID resuelto".to_string(),
            }
        })?;

        let endpoint = format!("https://store.steampowered.com/freelicense/addfreelicense/{sub_id}");
        if !endpoint.starts_with("https://store.steampowered.com/freelicense/addfreelicense/") {
            return Err(LootRadarError::InvalidInput(
                "Dominio inválido para reclamo en Steam".to_string(),
            ));
        }
        let referer = game
            .app_id
            .as_deref()
            .map(|id| format!("https://store.steampowered.com/app/{id}/"))
            .unwrap_or_else(|| format!("https://store.steampowered.com/sub/{sub_id}/"));

        debug!(sub_id = %sub_id, endpoint = %endpoint, "Enviando reclamo de licencia a Steam");

        let resp = with_exponential_backoff(
            "steam_addfreelicense",
            3,
            Duration::from_secs(2),
            is_transient_reqwest_error,
            || async {
                self.client
                    .post(&endpoint)
                    .header(COOKIE, creds.to_cookie_header())
                    .header(ORIGIN, "https://store.steampowered.com")
                    .header(REFERER, &referer)
                    .header("X-Requested-With", "XMLHttpRequest")
                    .form(&[("ajax", "true"), ("sessionid", creds.sessionid.as_str())])
                    .send()
                    .await
            },
        )
        .await?;

        if resp.url().as_str().contains("/login") || resp.status().as_u16() == 401 || resp.status().as_u16() == 403 {
            return Err(LootRadarError::SteamAuthExpired);
        }

        let status = resp.status();
        let body = resp.text().await?;
        let outcome = parse_addfreelicense_response(sub_id, status.as_u16(), &body)?;

        match outcome {
            ClaimOutcome::Claimed => {
                info!(title = %game.title, sub_id = %sub_id, "Juego reclamado en Steam");
            }
            ClaimOutcome::AlreadyOwned => {
                info!(title = %game.title, sub_id = %sub_id, "El juego ya estaba en la biblioteca de Steam");
            }
        }

        Ok(outcome)
    }
}

pub(crate) fn parse_addfreelicense_response(
    sub_id: &str,
    status_code: u16,
    body: &str,
) -> Result<ClaimOutcome> {
    let trimmed = body.trim();

    if trimmed.contains("login_btn_signin") || trimmed.contains("/login/") {
        return Err(LootRadarError::SteamAuthExpired);
    }

    if !(200..300).contains(&status_code) {
        return Err(LootRadarError::SteamClaimFailed {
            sub_id: sub_id.to_string(),
            reason: format!("HTTP {status_code}: {trimmed}"),
        });
    }

    // Steam devuelve `[]` cuando la licencia gratuita se añade correctamente.
    if trimmed == "[]" {
        return Ok(ClaimOutcome::Claimed);
    }

    if let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed) {
        if let Some(detail) = json.get("purchaseresultdetail").and_then(|v| v.as_i64()) {
            return match detail {
                0 => Ok(ClaimOutcome::Claimed),
                // 9 = AlreadyPurchased / ya en biblioteca
                9 => Ok(ClaimOutcome::AlreadyOwned),
                other => Err(LootRadarError::SteamClaimFailed {
                    sub_id: sub_id.to_string(),
                    reason: format!("purchaseresultdetail={other}"),
                }),
            };
        }

        if let Some(success) = json.get("success").and_then(|v| v.as_i64()) {
            if success == 1 {
                return Ok(ClaimOutcome::Claimed);
            }
        }

        if let Some(err) = json.get("error").and_then(|v| v.as_str()) {
            return Err(LootRadarError::SteamClaimFailed {
                sub_id: sub_id.to_string(),
                reason: err.to_string(),
            });
        }
    }

    Err(LootRadarError::SteamClaimFailed {
        sub_id: sub_id.to_string(),
        reason: format!("Respuesta no reconocida de Steam: {trimmed}"),
    })
}

#[derive(Debug, Deserialize)]
struct UserDataResponse {
    #[serde(rename = "rgOwnedApps", default)]
    rg_owned_apps: Vec<u64>,
    #[serde(rename = "rgOwnedPackages", default)]
    rg_owned_packages: Vec<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_steam_addfreelicense_responses() {
        assert_eq!(
            parse_addfreelicense_response("123", 200, "[]").expect("empty array is success"),
            ClaimOutcome::Claimed
        );
        assert_eq!(
            parse_addfreelicense_response("123", 200, r#"{"purchaseresultdetail":9}"#)
                .expect("detail 9 is already owned"),
            ClaimOutcome::AlreadyOwned
        );
        assert!(matches!(
            parse_addfreelicense_response("123", 200, r#"<div id="login_btn_signin"></div>"#),
            Err(LootRadarError::SteamAuthExpired)
        ));
    }
}
