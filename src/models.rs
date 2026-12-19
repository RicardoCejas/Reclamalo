use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use zeroize::Zeroize;

/// Tienda digital soportada por `loot-radar`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Store {
    Epic,
    Steam,
    Gog,
}

impl fmt::Display for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Store::Epic => write!(f, "Epic Games"),
            Store::Steam => write!(f, "Steam"),
            Store::Gog => write!(f, "GOG"),
        }
    }
}

/// Biblioteca conocida del usuario en Steam (`userdata`), usada para pre-filtrar juegos ya adquiridos.
#[derive(Debug, Clone, Default)]
pub struct OwnedLibrary {
    pub owned_apps: HashSet<u64>,
    pub owned_packages: HashSet<u64>,
}

impl OwnedLibrary {
    pub fn owns_game(&self, app_id: Option<&str>, sub_id: Option<&str>) -> bool {
        if let Some(app) = app_id.and_then(|s| s.parse::<u64>().ok()) {
            if self.owned_apps.contains(&app) {
                return true;
            }
        }
        if let Some(sub) = sub_id.and_then(|s| s.parse::<u64>().ok()) {
            if self.owned_packages.contains(&sub) {
                return true;
            }
        }
        false
    }
}

/// Estado del procesamiento de un juego detectado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimStatus {
    /// Detectado como 100% gratis (Free-to-Keep), pendiente de reclamo.
    Detected,
    /// Reclamado automáticamente con éxito.
    Claimed,
    /// Requiere acción manual del usuario (por ejemplo, Epic Games en navegador).
    ManualActionRequired,
    /// Ya existía en la biblioteca del usuario.
    AlreadyOwned,
    /// Ocultado por el usuario para no volver a mostrarse.
    Ignored,
    /// El intento de reclamo falló y puede reintentarse.
    Failed,
}

impl fmt::Display for ClaimStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClaimStatus::Detected => write!(f, "Detectado"),
            ClaimStatus::Claimed => write!(f, "Reclamado"),
            ClaimStatus::ManualActionRequired => write!(f, "Requiere acción manual"),
            ClaimStatus::AlreadyOwned => write!(f, "Ya en biblioteca"),
            ClaimStatus::Ignored => write!(f, "Oculto"),
            ClaimStatus::Failed => write!(f, "Fallido"),
        }
    }
}

/// Representación normalizada de un juego Free-to-Keep detectado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreeGame {
    /// Clave única determinista para evitar duplicados (ej. `epic:<id>` o `steam:<id>`).
    pub id: String,
    pub store: Store,
    pub title: String,
    pub url: String,
    pub app_id: Option<String>,
    pub sub_id: Option<String>,
    #[serde(default)]
    pub is_dlc: bool,
    pub original_price: Option<String>,
    pub ends_at: Option<DateTime<Utc>>,
    pub detected_at: DateTime<Utc>,
}

/// Registro persistido en `%APPDATA%/loot-radar/claimed.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimRecord {
    pub key: String,
    pub store: Store,
    pub title: String,
    pub url: String,
    pub status: ClaimStatus,
    #[serde(default)]
    pub is_dlc: bool,
    pub updated_at: DateTime<Utc>,
    pub notes: Option<String>,
}

/// Historial completo de juegos procesados localmente.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClaimHistory {
    pub records: BTreeMap<String, ClaimRecord>,
}

/// Credenciales de sesión de Steam almacenadas en el Administrador de Credenciales de Windows.
/// Se limpian automáticamente de la memoria RAM al destruirse (`Zeroize`) y ocultan sus secretos en `Debug`.
#[derive(Clone, Serialize, Deserialize)]
pub struct SteamCredentials {
    pub sessionid: String,
    pub steam_login_secure: String,
    pub saved_at: DateTime<Utc>,
}

impl fmt::Debug for SteamCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SteamCredentials")
            .field("sessionid", &"[PROTEGIDO]")
            .field("steam_login_secure", &"[PROTEGIDO]")
            .field("saved_at", &self.saved_at)
            .finish()
    }
}

impl Drop for SteamCredentials {
    fn drop(&mut self) {
        self.sessionid.zeroize();
        self.steam_login_secure.zeroize();
    }
}

impl SteamCredentials {
    /// Construye el valor del header `Cookie` para peticiones autenticadas a `store.steampowered.com`.
    pub fn to_cookie_header(&self) -> String {
        format!(
            "sessionid={}; steamLoginSecure={}",
            self.sessionid, self.steam_login_secure
        )
    }
}
