use std::future::Future;
use std::time::Duration;
use tracing::warn;

/// Ejecuta una operación asíncrona con reintentos y backoff exponencial ante fallos transitorios.
pub async fn with_exponential_backoff<T, E, F, Fut, P>(
    label: &str,
    max_attempts: usize,
    base_delay: Duration,
    mut should_retry: P,
    mut op: F,
) -> Result<T, E>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, E>>,
    P: FnMut(&E) -> bool,
    E: std::fmt::Display,
{
    let attempts = max_attempts.max(1);
    let mut delay = base_delay;

    for attempt in 1..=attempts {
        match op().await {
            Ok(val) => return Ok(val),
            Err(err) => {
                if attempt == attempts || !should_retry(&err) {
                    return Err(err);
                }
                warn!(
                    operation = label,
                    attempt = attempt,
                    max_attempts = attempts,
                    wait_ms = delay.as_millis() as u64,
                    error = %err,
                    "Error transitorio; reintentando con backoff exponencial"
                );
                tokio::time::sleep(delay).await;
                delay = delay.saturating_mul(2).min(Duration::from_secs(30));
            }
        }
    }

    unreachable!("attempts >= 1 guarantees return inside loop")
}

/// Determina si un `reqwest::Error` es transitorio (timeout, conexión o HTTP 429/5xx).
pub fn is_transient_reqwest_error(err: &reqwest::Error) -> bool {
    if err.is_timeout() || err.is_connect() {
        return true;
    }
    if let Some(status) = err.status() {
        let code = status.as_u16();
        return code == 429 || (500..=599).contains(&code);
    }
    false
}
