use crate::error::{LootRadarError, Result};
use crate::models::FreeGame;
use notify_rust::Notification;
use tracing::warn;

const APP_NAME: &str = "Reclamalo";

/// Wrapper para notificaciones nativas en Windows 11.
#[derive(Debug, Clone)]
pub struct Notifier {
    enabled: bool,
}

impl Notifier {
    pub fn new(enabled: bool) -> Self {
        Self { enabled }
    }

    /// Notifica que se ha detectado un juego Free-to-Keep.
    pub fn notify_detected(&self, game: &FreeGame) {
        let summary = format!("Juego gratis detectado en {}", game.store);
        let body = format!("{}\n{}", game.title, game.url);
        self.send_best_effort(&summary, &body);
    }

    /// Notifica que un juego fue reclamado automáticamente.
    pub fn notify_claimed(&self, game: &FreeGame) {
        let summary = format!("¡Juego reclamado en {}!", game.store);
        let body = format!("{} añadido a tu biblioteca.\n{}", game.title, game.url);
        self.send_best_effort(&summary, &body);
    }

    /// Notifica que un juego requiere reclamo manual en navegador (ej. Epic Games).
    pub fn notify_manual_action(&self, game: &FreeGame) {
        let summary = format!("{} requiere reclamo manual", game.store);
        let body = format!(
            "{} está 100% gratis por tiempo limitado.\nÁbrelo aquí: {}",
            game.title, game.url
        );
        self.send_best_effort(&summary, &body);
    }

    /// Envía una notificación y registra advertencia si el entorno no soporta toasts.
    fn send_best_effort(&self, summary: &str, body: &str) {
        if !self.enabled {
            return;
        }
        if let Err(err) = self.send(summary, body) {
            warn!(error = %err, "No se pudo mostrar la notificación de Windows");
        }
    }

    /// Envía la notificación nativa mediante `notify-rust`.
    pub fn send(&self, summary: &str, body: &str) -> Result<()> {
        if !self.enabled {
            return Ok(());
        }

        Notification::new()
            .appname(APP_NAME)
            .summary(summary)
            .body(body)
            .show()
            .map_err(|e| LootRadarError::Notification(e.to_string()))?;

        Ok(())
    }
}
