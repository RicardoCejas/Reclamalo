use thiserror::Error;

/// Errores de dominio e infraestructura de `loot-radar`.
#[derive(Debug, Error)]
pub enum LootRadarError {
    #[error("Error de red HTTP: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Error al deserializar JSON: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Error de entrada/salida: {0}")]
    Io(#[from] std::io::Error),

    #[error("Error en el Administrador de Credenciales (keyring): {0}")]
    Keyring(#[from] keyring::Error),

    #[error("Error al enviar notificación de Windows: {0}")]
    Notification(String),

    #[error("No se pudo resolver la variable de entorno %APPDATA% en Windows")]
    MissingAppData,

    #[error("No hay credenciales de Steam guardadas. Ejecuta `loot-radar login-steam` primero")]
    SteamAuthMissing,

    #[error("La sesión de Steam ha expirado o las cookies son inválidas. Ejecuta `loot-radar login-steam`")]
    SteamAuthExpired,

    #[error("No se pudo resolver el subID para el juego de Steam con appID {app_id}")]
    SteamSubIdNotFound { app_id: String },

    #[error("Falló el reclamo en Steam para subID {sub_id}: {reason}")]
    SteamClaimFailed { sub_id: String, reason: String },

    #[error("Entrada inválida: {0}")]
    InvalidInput(String),
}

pub type Result<T> = std::result::Result<T, LootRadarError>;
