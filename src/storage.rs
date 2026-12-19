use crate::error::{LootRadarError, Result};
use crate::models::{ClaimHistory, ClaimRecord, ClaimStatus, SteamCredentials};
use std::fs;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use tracing::{debug, info};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const APP_DIR_NAME: &str = "reclamalo";
const HISTORY_FILE_NAME: &str = "claimed.json";
const CONFIG_FILE_NAME: &str = "config.json";
const KEYRING_SERVICE: &str = "reclamalo";
const KEYRING_STEAM_USER: &str = "steam-session";
const RUN_REG_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_REG_VALUE: &str = "Reclamalo";

/// Preferencias persistentes de Reclamalo en `%APPDATA%/reclamalo/config.json`.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub intervalo_horas: u64,
    pub notificaciones_activas: bool,
    pub auto_activar_al_abrir: bool,
    pub abrir_epic_en_navegador: bool,
    pub abrir_epic_en_app: bool,
    pub escala_texto: f32,
    pub tema_fondo: String,
    pub color_acento: String,
    pub radio_bordes: f32,
    pub diseno_compacto: bool,
    pub guia_steam_vista: bool,
    pub ocultos: Vec<String>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            intervalo_horas: 5,
            notificaciones_activas: true,
            auto_activar_al_abrir: true,
            abrir_epic_en_navegador: true,
            abrir_epic_en_app: false,
            escala_texto: 1.0,
            tema_fondo: "oscuro".to_string(),
            color_acento: "turquesa".to_string(),
            radio_bordes: 8.0,
            diseno_compacto: false,
            guia_steam_vista: false,
            ocultos: Vec::new(),
        }
    }
}

/// Gestiona la persistencia local del historial de reclamos en `%APPDATA%/loot-radar/claimed.json`
/// y el almacenamiento seguro de cookies de Steam en Windows Credential Manager.
#[derive(Debug, Clone)]
pub struct Storage {
    history_path: PathBuf,
    history: ClaimHistory,
}

impl Storage {
    /// Abre o inicializa el almacenamiento en `%APPDATA%/loot-radar/claimed.json`.
    pub fn open() -> Result<Self> {
        let history_path = default_history_path()?;
        Self::open_at(history_path)
    }

    /// Abre o inicializa el almacenamiento en una ruta específica.
    pub fn open_at(history_path: PathBuf) -> Result<Self> {
        if let Some(parent) = history_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let history = if history_path.exists() {
            let raw = fs::read_to_string(&history_path)?;
            if raw.trim().is_empty() {
                ClaimHistory::default()
            } else {
                serde_json::from_str::<ClaimHistory>(&raw)?
            }
        } else {
            ClaimHistory::default()
        };

        debug!(path = %history_path.display(), count = history.records.len(), "Historial cargado");
        Ok(Self {
            history_path,
            history,
        })
    }

    /// Ruta del archivo `claimed.json`.
    pub fn history_path(&self) -> &Path {
        &self.history_path
    }

    /// Devuelve todos los registros ordenados por clave.
    pub fn records(&self) -> impl Iterator<Item = &ClaimRecord> {
        self.history.records.values()
    }

    /// Indica si el juego ya fue reclamado, marcado como propiedad, ocultado o notificado.
    pub fn is_already_handled(&self, key: &str) -> bool {
        matches!(
            self.history.records.get(key).map(|r| r.status),
            Some(
                ClaimStatus::Claimed
                    | ClaimStatus::AlreadyOwned
                    | ClaimStatus::ManualActionRequired
                    | ClaimStatus::Ignored
            )
        )
    }

    /// Limpia todo el historial local y guarda el archivo vacío.
    pub fn clear_history(&mut self) -> Result<()> {
        self.history.records.clear();
        self.save()
    }

    /// Inserta o actualiza un registro y persiste `claimed.json` de forma atómica.
    pub fn upsert_record(&mut self, record: ClaimRecord) -> Result<()> {
        self.history.records.insert(record.key.clone(), record);
        self.save()
    }

    /// Persiste el historial actual en disco mediante escritura temporal + reemplazo.
    pub fn save(&self) -> Result<()> {
        if let Some(parent) = self.history_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let serialized = serde_json::to_string_pretty(&self.history)?;
        let temp_path = self.history_path.with_extension("json.tmp");
        fs::write(&temp_path, serialized)?;
        fs::rename(&temp_path, &self.history_path)?;
        Ok(())
    }

    /// Guarda las cookies de Steam en el Administrador de Credenciales de Windows.
    pub fn save_steam_credentials(creds: &SteamCredentials) -> Result<()> {
        if creds.sessionid.trim().is_empty() || creds.steam_login_secure.trim().is_empty() {
            return Err(LootRadarError::InvalidInput(
                "sessionid y steamLoginSecure no pueden estar vacíos".to_string(),
            ));
        }

        let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_STEAM_USER)?;
        let payload = serde_json::to_string(creds)?;
        entry.set_password(&payload)?;
        info!("Credenciales de Steam guardadas de forma segura en Windows Credential Manager");
        Ok(())
    }

    /// Lee las cookies de Steam desde el Administrador de Credenciales de Windows.
    pub fn load_steam_credentials() -> Result<SteamCredentials> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_STEAM_USER)?;
        let payload = match entry.get_password() {
            Ok(p) => p,
            Err(keyring::Error::NoEntry) => return Err(LootRadarError::SteamAuthMissing),
            Err(err) => return Err(LootRadarError::Keyring(err)),
        };

        let creds = serde_json::from_str::<SteamCredentials>(&payload)?;
        if creds.sessionid.trim().is_empty() || creds.steam_login_secure.trim().is_empty() {
            return Err(LootRadarError::SteamAuthMissing);
        }
        Ok(creds)
    }

    /// Elimina las cookies de Steam almacenadas en Windows Credential Manager.
    pub fn delete_steam_credentials() -> Result<()> {
        let entry = keyring::Entry::new(KEYRING_SERVICE, KEYRING_STEAM_USER)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(LootRadarError::Keyring(err)),
        }
    }

    /// Carga las preferencias locales desde `%APPDATA%/reclamalo/config.json`.
    pub fn load_config() -> AppConfig {
        let Ok(path) = default_config_path() else {
            return AppConfig::default();
        };
        let Ok(raw) = fs::read_to_string(path) else {
            return AppConfig::default();
        };
        serde_json::from_str(&raw).unwrap_or_default()
    }

    /// Guarda las preferencias locales en `%APPDATA%/reclamalo/config.json`.
    pub fn save_config(config: &AppConfig) -> Result<()> {
        let path = default_config_path()?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(config)?;
        fs::write(path, json)?;
        Ok(())
    }

    /// Consulta si Reclamalo está registrado para iniciar con Windows.
    pub fn is_windows_autostart_enabled() -> bool {
        let mut cmd = std::process::Command::new("reg");
        cmd.args(["query", RUN_REG_KEY, "/v", RUN_REG_VALUE]);
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.output().map(|o| o.status.success()).unwrap_or(false)
    }

    /// Activa o desactiva el inicio automático con Windows en `HKCU\...\Run`.
    pub fn set_windows_autostart(enabled: bool, exe_path: &Path) -> Result<()> {
        if enabled {
            let value = format!("\"{}\" --auto", exe_path.display());
            let mut cmd = std::process::Command::new("reg");
            cmd.args([
                "add",
                RUN_REG_KEY,
                "/v",
                RUN_REG_VALUE,
                "/t",
                "REG_SZ",
                "/d",
                &value,
                "/f",
            ]);
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            let status = cmd.status()?;
            if !status.success() {
                return Err(LootRadarError::InvalidInput(
                    "No se pudo registrar el inicio automático en Windows".to_string(),
                ));
            }
        } else {
            let mut cmd = std::process::Command::new("reg");
            cmd.args(["delete", RUN_REG_KEY, "/v", RUN_REG_VALUE, "/f"]);
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            let _ = cmd.status()?;
        }
        Ok(())
    }
}

fn default_config_path() -> Result<PathBuf> {
    let app_data = std::env::var_os("APPDATA").ok_or(LootRadarError::MissingAppData)?;
    Ok(PathBuf::from(app_data)
        .join(APP_DIR_NAME)
        .join(CONFIG_FILE_NAME))
}

fn default_history_path() -> Result<PathBuf> {
    let app_data = std::env::var_os("APPDATA").ok_or(LootRadarError::MissingAppData)?;
    Ok(PathBuf::from(app_data)
        .join(APP_DIR_NAME)
        .join(HISTORY_FILE_NAME))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Store;
    use chrono::Utc;

    #[test]
    fn storage_persists_and_deduplicates_records() {
        let temp_dir = std::env::temp_dir().join(format!(
            "loot-radar-test-{}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let history_path = temp_dir.join("claimed.json");

        let mut storage = Storage::open_at(history_path.clone()).expect("open_at");
        assert!(!storage.is_already_handled("steam:12345"));

        storage
            .upsert_record(ClaimRecord {
                key: "steam:12345".to_string(),
                store: Store::Steam,
                title: "Test Game".to_string(),
                url: "https://store.steampowered.com/app/12345".to_string(),
                status: ClaimStatus::Claimed,
                is_dlc: false,
                updated_at: Utc::now(),
                notes: None,
            })
            .expect("upsert");

        assert!(storage.is_already_handled("steam:12345"));

        let reopened = Storage::open_at(history_path).expect("reopen");
        assert!(reopened.is_already_handled("steam:12345"));

        let _ = fs::remove_dir_all(temp_dir);
    }

    #[test]
    fn failed_records_can_be_retried() {
        let temp_dir = std::env::temp_dir().join(format!(
            "loot-radar-retry-{}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let history_path = temp_dir.join("claimed.json");

        let mut storage = Storage::open_at(history_path).expect("open_at");
        storage
            .upsert_record(ClaimRecord {
                key: "steam:999".to_string(),
                store: Store::Steam,
                title: "Retry Game".to_string(),
                url: "https://store.steampowered.com/app/999".to_string(),
                status: ClaimStatus::Failed,
                is_dlc: false,
                updated_at: Utc::now(),
                notes: Some("timeout".to_string()),
            })
            .expect("upsert");

        assert!(!storage.is_already_handled("steam:999"));
        let _ = fs::remove_dir_all(temp_dir);
    }
}
