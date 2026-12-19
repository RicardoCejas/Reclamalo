use anyhow::{Context, Result};
use chrono::Utc;
use clap::{Parser, Subcommand};
use reclamalo::epic::EpicDetector;
use reclamalo::gog::GogDetector;
use reclamalo::models::{ClaimRecord, ClaimStatus, FreeGame, OwnedLibrary, SteamCredentials, Store};
use reclamalo::notifier::Notifier;
use reclamalo::steam::{ClaimOutcome, SteamClaimer, SteamDetector};
use reclamalo::storage::Storage;
use reqwest::Client;
use std::io::{self, Write};
use std::time::Duration;
use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

#[derive(Debug, Parser)]
#[command(
    name = "reclamalo",
    version,
    about = "Detector y reclamador automático de juegos 100% gratis (Gratis para siempre) para Epic Games y Steam"
)]
struct Cli {
    /// Desactiva las notificaciones nativas de Windows 11.
    #[arg(long, global = true)]
    no_notify: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum Commands {
    /// Guarda y valida tus cookies de sesión de Steam en el Administrador de Credenciales de Windows.
    LoginSteam {
        /// Valor de la cookie `sessionid` de store.steampowered.com.
        #[arg(long)]
        sessionid: Option<String>,
        /// Valor de la cookie `steamLoginSecure` de store.steampowered.com.
        #[arg(long)]
        steam_login_secure: Option<String>,
    },
    /// Consulta Epic Games y Steam una sola vez y muestra los juegos Free-to-Keep activos.
    Check,
    /// Detecta juegos Free-to-Keep, reclama automáticamente en Steam y notifica los de Epic Games.
    Claim,
    /// Ejecuta el ciclo de detección y reclamo automáticamente cada 6 horas en segundo plano.
    Daemon {
        /// Intervalo en horas entre comprobaciones (por defecto: 6).
        #[arg(long, default_value_t = 6)]
        interval_hours: u64,
    },
    /// Muestra todos los juegos registrados en el historial local (`claimed.json`).
    History,
}

#[tokio::main]
async fn main() -> Result<()> {
    init_tracing();
    let cli = Cli::parse();

    let client = Client::builder()
        .user_agent(USER_AGENT)
        .https_only(true)
        .timeout(Duration::from_secs(30))
        .build()
        .context("No se pudo inicializar el cliente HTTP")?;

    let notifier = Notifier::new(!cli.no_notify);

    match cli.command {
        Commands::LoginSteam {
            sessionid,
            steam_login_secure,
        } => handle_login_steam(&client, sessionid, steam_login_secure).await,
        Commands::Check => handle_check(&client, &notifier).await,
        Commands::Claim => handle_claim(&client, &notifier).await,
        Commands::Daemon { interval_hours } => {
            handle_daemon(&client, &notifier, interval_hours).await
        }
        Commands::History => handle_history(),
    }
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(false)
        .init();
}

async fn handle_login_steam(
    client: &Client,
    sessionid: Option<String>,
    steam_login_secure: Option<String>,
) -> Result<()> {
    let sessionid = match sessionid {
        Some(v) => v.trim().to_string(),
        None => prompt_input("Ingresa tu cookie `sessionid` de store.steampowered.com: ")?,
    };

    let steam_login_secure = match steam_login_secure {
        Some(v) => v.trim().to_string(),
        None => prompt_input("Ingresa tu cookie `steamLoginSecure` de store.steampowered.com: ")?,
    };

    let creds = SteamCredentials {
        sessionid,
        steam_login_secure,
        saved_at: Utc::now(),
    };

    let claimer = SteamClaimer::new(client.clone());
    info!("Verificando validez de las cookies con store.steampowered.com...");
    let valid = claimer
        .verify_session(&creds)
        .await
        .context("Error al verificar la sesión de Steam")?;

    if !valid {
        anyhow::bail!(
            "Las cookies proporcionadas no corresponden a una sesión activa de Steam. \
             Asegúrate de copiar `sessionid` y `steamLoginSecure` desde https://store.steampowered.com"
        );
    }

    Storage::save_steam_credentials(&creds)
        .context("No se pudieron guardar las credenciales en Windows Credential Manager")?;

    println!("Sesión de Steam verificada y guardada de forma segura en Windows Credential Manager.");
    Ok(())
}

async fn handle_check(client: &Client, notifier: &Notifier) -> Result<()> {
    let storage = Storage::open().context("No se pudo abrir el almacenamiento local")?;
    let games = detect_all_stores(client).await;

    if games.is_empty() {
        info!("No se encontraron juegos 100% gratis (Free-to-Keep) activos en este momento.");
    } else {
        println!("\n=== Juegos Free-to-Keep activos ({}) ===", games.len());
        for game in &games {
            let already = storage.is_already_handled(&game.id);
            let tag = if already { "YA PROCESADO" } else { "NUEVO" };
            let orig = game.original_price.as_deref().unwrap_or("N/A");
            println!(
                "[{tag}] [{}] {} (antes {orig}) -> {}",
                game.store, game.title, game.url
            );
            if !already {
                notifier.notify_detected(game);
            }
        }
        println!();
    }

    let epic = EpicDetector::new(client.clone());
    if let Ok(upcoming) = epic.fetch_upcoming_games().await {
        if !upcoming.is_empty() {
            println!("=== Próximos juegos gratis en Epic Games ({}) ===", upcoming.len());
            for item in upcoming {
                println!(
                    "[PRÓXIMAMENTE] {} | Inicia: {} | {}",
                    item.title,
                    item.starts_at.format("%Y-%m-%d %H:%M UTC"),
                    item.url
                );
            }
            println!();
        }
    }

    Ok(())
}

fn handle_history() -> Result<()> {
    let storage = Storage::open().context("No se pudo abrir el almacenamiento local")?;
    let records: Vec<_> = storage.records().collect();

    println!("\nHistorial local: {}", storage.history_path().display());
    if records.is_empty() {
        println!("Aún no hay juegos reclamados o registrados en el historial.");
        return Ok(());
    }

    println!("=== Juegos en historial ({}) ===", records.len());
    for rec in records {
        println!(
            "[{}] [{}] {} ({}) -> {}",
            rec.status,
            rec.store,
            rec.title,
            rec.updated_at.format("%Y-%m-%d %H:%M UTC"),
            rec.url
        );
    }
    println!();
    Ok(())
}

async fn handle_claim(client: &Client, notifier: &Notifier) -> Result<()> {
    let mut storage = Storage::open().context("No se pudo abrir el almacenamiento local")?;
    let games = detect_all_stores(client).await;

    if games.is_empty() {
        info!("No hay juegos Free-to-Keep nuevos para reclamar.");
        return Ok(());
    }

    let claimer = SteamClaimer::new(client.clone());
    let mut steam_creds: Option<SteamCredentials> = None;
    let mut steam_owned: Option<OwnedLibrary> = None;

    for game in games {
        if storage.is_already_handled(&game.id) {
            info!(id = %game.id, title = %game.title, "Omitido: ya procesado previamente");
            continue;
        }

        match game.store {
            Store::Steam => {
                if steam_creds.is_none() {
                    match Storage::load_steam_credentials() {
                        Ok(creds) => {
                            steam_owned = claimer.fetch_owned_library(&creds).await.ok();
                            steam_creds = Some(creds);
                        }
                        Err(err) => {
                            warn!(error = %err, "No se pudo reclamar en Steam por falta de credenciales");
                            notifier.notify_detected(&game);
                            continue;
                        }
                    }
                }

                let Some(creds) = steam_creds.as_ref() else {
                    continue;
                };

                if steam_owned
                    .as_ref()
                    .is_some_and(|lib| lib.owns_game(game.app_id.as_deref(), game.sub_id.as_deref()))
                {
                    info!(title = %game.title, "Omitido en Steam: ya presente en userdata");
                    storage.upsert_record(build_record(
                        &game,
                        ClaimStatus::AlreadyOwned,
                        Some("Detectado en userdata de Steam".to_string()),
                    ))?;
                    continue;
                }

                match claimer.claim_game(&game, creds).await {
                    Ok(ClaimOutcome::Claimed) => {
                        notifier.notify_claimed(&game);
                        storage.upsert_record(build_record(
                            &game,
                            ClaimStatus::Claimed,
                            game.sub_id.as_ref().map(|s| format!("subID={s}")),
                        ))?;
                    }
                    Ok(ClaimOutcome::AlreadyOwned) => {
                        storage.upsert_record(build_record(
                            &game,
                            ClaimStatus::AlreadyOwned,
                            Some("Ya presente en la cuenta".to_string()),
                        ))?;
                    }
                    Err(err) => {
                        error!(title = %game.title, error = %err, "Error al reclamar juego en Steam");
                        storage.upsert_record(build_record(
                            &game,
                            ClaimStatus::Failed,
                            Some(err.to_string()),
                        ))?;
                    }
                }
            }
            Store::Epic | Store::Gog => {
                // Epic Games Store y GOG requieren checkout/sesión interactiva en navegador,
                // por lo que notificamos al usuario y lo registramos para no repetir alertas.
                info!(
                    store = %game.store,
                    title = %game.title,
                    url = %game.url,
                    "Juego detectado: requiere reclamo manual en navegador"
                );
                notifier.notify_manual_action(&game);
                storage.upsert_record(build_record(
                    &game,
                    ClaimStatus::ManualActionRequired,
                    Some("Notificado para reclamo manual en navegador".to_string()),
                ))?;
            }
        }
    }

    Ok(())
}

async fn handle_daemon(client: &Client, notifier: &Notifier, interval_hours: u64) -> Result<()> {
    let hours = interval_hours.max(1);
    let interval_duration = Duration::from_secs(hours * 60 * 60);
    info!(
        interval_hours = hours,
        "Iniciando modo daemon de loot-radar (Ctrl+C para detener)"
    );

    let mut ticker = tokio::time::interval(interval_duration);
    loop {
        tokio::select! {
            _ = ticker.tick() => {
                info!("Ejecutando ciclo programado de detección y reclamo...");
                if let Err(err) = handle_claim(client, notifier).await {
                    error!(error = %err, "Error durante el ciclo del daemon");
                }
                info!(next_check_in_hours = hours, "Ciclo completado. Esperando siguiente ejecución");
            }
            _ = tokio::signal::ctrl_c() => {
                info!("Señal de interrupción recibida. Cerrando loot-radar limpiamente.");
                break;
            }
        }
    }

    Ok(())
}

async fn detect_all_stores(client: &Client) -> Vec<FreeGame> {
    let epic = EpicDetector::new(client.clone());
    let steam = SteamDetector::new(client.clone());
    let gog = GogDetector::new(client.clone());

    let (epic_res, steam_res, gog_res) = tokio::join!(
        epic.fetch_free_games(),
        steam.fetch_free_games(),
        gog.fetch_free_games()
    );

    let mut games = Vec::new();
    match epic_res {
        Ok(mut list) => games.append(&mut list),
        Err(err) => error!(error = %err, "Fallo al consultar Epic Games Store"),
    }
    match steam_res {
        Ok(mut list) => games.append(&mut list),
        Err(err) => error!(error = %err, "Fallo al consultar Steam Store"),
    }
    match gog_res {
        Ok(mut list) => games.append(&mut list),
        Err(err) => error!(error = %err, "Fallo al consultar GOG.com"),
    }
    games
}

fn build_record(game: &FreeGame, status: ClaimStatus, notes: Option<String>) -> ClaimRecord {
    ClaimRecord {
        key: game.id.clone(),
        store: game.store,
        title: game.title.clone(),
        url: game.url.clone(),
        status,
        is_dlc: game.is_dlc,
        updated_at: Utc::now(),
        notes,
    }
}

fn prompt_input(label: &str) -> Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut buf = String::new();
    io::stdin().read_line(&mut buf)?;
    let trimmed = buf.trim().to_string();
    if trimmed.is_empty() {
        anyhow::bail!("El valor ingresado no puede estar vacío");
    }
    Ok(trimmed)
}
