#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use chrono::{DateTime, Local, Utc};
use eframe::egui::{self, Color32, RichText, Rounding, Stroke, Vec2};
use reclamalo::epic::detector::UpcomingEpicGame;
use reclamalo::epic::EpicDetector;
use reclamalo::error::LootRadarError;
use reclamalo::gog::GogDetector;
use reclamalo::models::{ClaimRecord, ClaimStatus, FreeGame, OwnedLibrary, SteamCredentials, Store};
use reclamalo::notifier::Notifier;
use reclamalo::steam::{ClaimOutcome, SteamClaimer, SteamDetector};
use reclamalo::storage::{AppConfig, Storage};
use reqwest::Client;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem};
use tray_icon::{MouseButton, TrayIcon, TrayIconBuilder, TrayIconEvent};
use zeroize::Zeroize;

const USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const LOGO_BYTES: &[u8] = include_bytes!("../../assets/logo.png");
const EMPTY_RADAR_BYTES: &[u8] = include_bytes!("../../assets/empty_radar.png");
const ICON_STEAM_BYTES: &[u8] = include_bytes!("../../assets/icon_steam.png");
const ICON_EPIC_BYTES: &[u8] = include_bytes!("../../assets/icon_epic.png");
const ICON_GOG_BYTES: &[u8] = include_bytes!("../../assets/icon_gog.png");

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

// Paleta base y utilidades de tema dinámico
const BG_WINDOW: Color32 = Color32::from_rgb(18, 19, 22);
const BG_SURFACE: Color32 = Color32::from_rgb(26, 28, 33);
const BG_ELEVATED: Color32 = Color32::from_rgb(34, 37, 44);
const BORDER_SUBTLE: Color32 = Color32::from_rgb(45, 49, 58);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(244, 244, 245);
const TEXT_MUTED: Color32 = Color32::from_rgb(156, 163, 175);
const ACCENT_TEAL: Color32 = Color32::from_rgb(20, 184, 166);
const ACCENT_STEAM: Color32 = Color32::from_rgb(56, 189, 248);
const ACCENT_EPIC: Color32 = Color32::from_rgb(161, 161, 170);
const ACCENT_GOG: Color32 = Color32::from_rgb(192, 132, 252);
const STATUS_OK: Color32 = Color32::from_rgb(34, 197, 94);
const STATUS_WARN: Color32 = Color32::from_rgb(245, 158, 11);
const STATUS_ERR: Color32 = Color32::from_rgb(239, 68, 68);

#[derive(Debug, Clone, Copy)]
struct TemaVisual {
    bg_window: Color32,
    bg_surface: Color32,
    bg_elevated: Color32,
    border: Color32,
    acento: Color32,
    radio: f32,
    compacto: bool,
}

fn tema_desde_config(cfg: &AppConfig) -> TemaVisual {
    let (bg_window, bg_surface, bg_elevated, border) = match cfg.tema_fondo.as_str() {
        "grafito" => (
            Color32::from_rgb(22, 26, 35),
            Color32::from_rgb(30, 35, 46),
            Color32::from_rgb(40, 46, 60),
            Color32::from_rgb(54, 62, 80),
        ),
        "oled" => (
            Color32::from_rgb(8, 9, 11),
            Color32::from_rgb(15, 16, 20),
            Color32::from_rgb(24, 26, 32),
            Color32::from_rgb(36, 39, 46),
        ),
        "esmeralda" => (
            Color32::from_rgb(14, 22, 20),
            Color32::from_rgb(21, 32, 29),
            Color32::from_rgb(29, 44, 40),
            Color32::from_rgb(42, 64, 58),
        ),
        _ => (BG_WINDOW, BG_SURFACE, BG_ELEVATED, BORDER_SUBTLE),
    };

    let acento = match cfg.color_acento.as_str() {
        "azul" => Color32::from_rgb(56, 189, 248),
        "violeta" => Color32::from_rgb(167, 139, 250),
        "ambar" => Color32::from_rgb(245, 158, 11),
        "verde" => Color32::from_rgb(34, 197, 94),
        _ => ACCENT_TEAL,
    };

    TemaVisual {
        bg_window,
        bg_surface,
        bg_elevated,
        border,
        acento,
        radio: cfg.radio_bordes.clamp(0.0, 18.0),
        compacto: cfg.diseno_compacto,
    }
}

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1020.0, 680.0])
        .with_min_inner_size([800.0, 540.0])
        .with_title("Reclamalo");

    if let Some(icono) = cargar_icono_ventana() {
        viewport = viewport.with_icon(Arc::new(icono));
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Reclamalo",
        options,
        Box::new(|cc| {
            configurar_tema(&cc.egui_ctx);
            Ok(Box::new(ReclamaloApp::new(cc.egui_ctx.clone())))
        }),
    )
}

fn configurar_tema(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.visuals = egui::Visuals::dark();
    style.visuals.window_fill = BG_WINDOW;
    style.visuals.panel_fill = BG_WINDOW;
    style.visuals.faint_bg_color = BG_SURFACE;
    style.visuals.extreme_bg_color = Color32::from_rgb(14, 15, 18);
    style.visuals.widgets.noninteractive.bg_fill = BG_SURFACE;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    style.visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    style.visuals.widgets.inactive.rounding = Rounding::same(6.0);
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(46, 50, 60);
    style.visuals.widgets.hovered.rounding = Rounding::same(6.0);
    style.visuals.widgets.active.bg_fill = ACCENT_TEAL;
    style.visuals.widgets.active.rounding = Rounding::same(6.0);
    style.visuals.selection.bg_fill = Color32::from_rgb(17, 94, 89);
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 7.0);
    ctx.set_style(style);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Seccion {
    Descubrir,
    Historial,
    Cuentas,
    Ajustes,
    Actividad,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FiltroHistorial {
    Todos,
    Steam,
    Epic,
    Gog,
}

#[derive(Debug)]
enum EventoApp {
    Registro(String),
    BusquedaFinalizada {
        activos: Vec<FreeGame>,
        proximos: Vec<UpcomingEpicGame>,
        historial: Vec<ClaimRecord>,
    },
    ReclamoFinalizado {
        activos: Vec<FreeGame>,
        proximos: Vec<UpcomingEpicGame>,
        historial: Vec<ClaimRecord>,
        reclamados_steam: usize,
        manuales_epic: usize,
    },
    ResultadoLoginSteam(Result<String, String>),
    SesionSteamCerrada(Result<(), String>),
    SteamSesionExpirada,
}

struct ReclamaloApp {
    ctx: egui::Context,
    rt: Arc<tokio::runtime::Runtime>,
    client: Client,
    tx: Sender<EventoApp>,
    rx: Receiver<EventoApp>,
    logo_textura: Option<egui::TextureHandle>,
    empty_radar_textura: Option<egui::TextureHandle>,
    icon_steam: Option<egui::TextureHandle>,
    icon_epic: Option<egui::TextureHandle>,
    icon_gog: Option<egui::TextureHandle>,

    seccion_activa: Seccion,
    filtro_historial: FiltroHistorial,
    ocupado: bool,
    estado_texto: String,

    juegos_activos: Vec<FreeGame>,
    proximos_epic: Vec<UpcomingEpicGame>,
    historial: Vec<ClaimRecord>,
    registros: Vec<String>,

    config: AppConfig,
    iniciar_con_windows: bool,
    auto_activo: bool,
    proxima_revision: Option<Instant>,

    // Cuenta Steam
    steam_conectado: bool,
    steam_pegado_rapido: String,
    steam_sessionid: String,
    steam_login_secure: String,
    mostrar_cookies: bool,
    mensaje_steam: Option<(bool, String)>,
    mostrar_guia_steam: bool,
    guia_recien_abierta: bool,
    guia_ventana_externa: bool,

    // Bandeja del sistema (System Tray)
    _tray_icon: Option<TrayIcon>,
    tray_abrir_id: Option<MenuId>,
    tray_salir_id: Option<MenuId>,
    tray_solicita_abrir: Arc<AtomicBool>,
    tray_solicita_salir: Arc<AtomicBool>,
    cerrar_salir: bool,
}

impl ReclamaloApp {
    fn new(ctx: egui::Context) -> Self {
        let rt = Arc::new(
            tokio::runtime::Runtime::new().unwrap_or_else(|e| {
                panic!("No se pudo iniciar Tokio: {e}");
            }),
        );
        let client = Client::builder()
            .user_agent(USER_AGENT)
            .https_only(true)
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| Client::new());

        let (tx, rx) = mpsc::channel();
        let historial = cargar_historial();
        let steam_conectado = Storage::load_steam_credentials().is_ok();
        let config = Storage::load_config();
        let iniciar_con_windows = Storage::is_windows_autostart_enabled();
        let modo_auto_inicio =
            std::env::args().any(|a| a == "--auto") || config.auto_activar_al_abrir;
        let mostrar_guia_steam = false;
        let logo_textura = cargar_textura(&ctx, "reclamalo-logo", LOGO_BYTES);
        let empty_radar_textura = cargar_textura(&ctx, "reclamalo-empty", EMPTY_RADAR_BYTES);
        let icon_steam = cargar_textura(&ctx, "icon-steam", ICON_STEAM_BYTES);
        let icon_epic = cargar_textura(&ctx, "icon-epic", ICON_EPIC_BYTES);
        let icon_gog = cargar_textura(&ctx, "icon-gog", ICON_GOG_BYTES);

        let tray_solicita_abrir = Arc::new(AtomicBool::new(false));
        let tray_solicita_salir = Arc::new(AtomicBool::new(false));
        let (tray_icon_opt, tray_abrir_id, tray_salir_id) =
            crear_tray_icon(&ctx, &tray_solicita_abrir, &tray_solicita_salir);

        let mut app = Self {
            ctx,
            rt,
            client,
            tx,
            rx,
            logo_textura,
            empty_radar_textura,
            icon_steam,
            icon_epic,
            icon_gog,
            seccion_activa: Seccion::Descubrir,
            filtro_historial: FiltroHistorial::Todos,
            ocupado: false,
            estado_texto: "Listo".to_string(),
            juegos_activos: Vec::new(),
            proximos_epic: Vec::new(),
            historial,
            registros: Vec::new(),
            config,
            iniciar_con_windows,
            auto_activo: modo_auto_inicio,
            proxima_revision: None,
            steam_conectado,
            steam_pegado_rapido: String::new(),
            steam_sessionid: String::new(),
            steam_login_secure: String::new(),
            mostrar_cookies: false,
            mensaje_steam: None,
            mostrar_guia_steam,
            guia_recien_abierta: false,
            guia_ventana_externa: false,
            _tray_icon: tray_icon_opt,
            tray_abrir_id,
            tray_salir_id,
            tray_solicita_abrir,
            tray_solicita_salir,
            cerrar_salir: false,
        };

        app.aplicar_tema_dinamico(&app.ctx.clone());
        app.agregar_registro(format!(
            "Aplicación iniciada (revisión cada {}h).",
            app.config.intervalo_horas
        ));
        if modo_auto_inicio {
            app.iniciar_reclamo();
        } else {
            app.iniciar_busqueda();
        }
        app
    }

    fn aplicar_tema_dinamico(&self, ctx: &egui::Context) {
        let tema = tema_desde_config(&self.config);
        ctx.set_zoom_factor(self.config.escala_texto.clamp(0.85, 1.40));
        let mut style = (*ctx.style()).clone();
        style.visuals = egui::Visuals::dark();
        style.visuals.window_fill = tema.bg_window;
        style.visuals.panel_fill = tema.bg_window;
        style.visuals.faint_bg_color = tema.bg_surface;
        style.visuals.extreme_bg_color = Color32::from_rgb(12, 13, 16);
        style.visuals.widgets.noninteractive.bg_fill = tema.bg_surface;
        style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, tema.border);
        style.visuals.widgets.inactive.bg_fill = tema.bg_elevated;
        style.visuals.widgets.inactive.rounding = Rounding::same((tema.radio - 2.0).max(2.0));
        style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(50, 56, 68);
        style.visuals.widgets.hovered.rounding = Rounding::same((tema.radio - 2.0).max(2.0));
        style.visuals.widgets.active.bg_fill = tema.acento;
        style.visuals.widgets.active.rounding = Rounding::same((tema.radio - 2.0).max(2.0));
        style.visuals.selection.bg_fill = tema.acento.linear_multiply(0.35);
        style.spacing.item_spacing = if tema.compacto {
            Vec2::new(7.0, 5.0)
        } else {
            Vec2::new(10.0, 8.0)
        };
        style.spacing.button_padding = if tema.compacto {
            Vec2::new(9.0, 5.0)
        } else {
            Vec2::new(12.0, 7.0)
        };
        ctx.set_style(style);
    }

    fn agregar_registro(&mut self, msg: impl Into<String>) {
        let hora = Local::now().format("%H:%M:%S");
        self.registros.push(format!("[{hora}] {}", msg.into()));
        if self.registros.len() > 300 {
            let exceso = self.registros.len() - 300;
            self.registros.drain(0..exceso);
        }
    }

    fn iniciar_busqueda(&mut self) {
        if self.ocupado {
            return;
        }
        self.ocupado = true;
        self.estado_texto = "Buscando juegos...".to_string();
        self.agregar_registro("Consultando Epic Games y Steam...");

        let client = self.client.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let notificar = self.config.notificaciones_activas;

        self.rt.spawn(async move {
            let epic = EpicDetector::new(client.clone());
            let steam = SteamDetector::new(client.clone());
            let gog = GogDetector::new(client.clone());

            let (epic_res, proximos_res, steam_res, gog_res) = tokio::join!(
                epic.fetch_free_games(),
                epic.fetch_upcoming_games(),
                steam.fetch_free_games(),
                gog.fetch_free_games()
            );

            let mut activos = Vec::new();
            match epic_res {
                Ok(mut lista) => {
                    let _ = tx.send(EventoApp::Registro(format!(
                        "Epic Games: {} oferta(s) gratuita(s) activa(s).",
                        lista.len()
                    )));
                    activos.append(&mut lista);
                }
                Err(e) => {
                    let _ = tx.send(EventoApp::Registro(format!("Error en Epic Games: {e}")));
                }
            }

            let proximos = match proximos_res {
                Ok(lista) => lista,
                Err(e) => {
                    let _ = tx.send(EventoApp::Registro(format!(
                        "Error al consultar próximos de Epic: {e}"
                    )));
                    Vec::new()
                }
            };

            match steam_res {
                Ok(mut lista) => {
                    let _ = tx.send(EventoApp::Registro(format!(
                        "Steam: {} oferta(s) gratuita(s) activa(s).",
                        lista.len()
                    )));
                    activos.append(&mut lista);
                }
                Err(e) => {
                    let _ = tx.send(EventoApp::Registro(format!("Error en Steam: {e}")));
                }
            }

            match gog_res {
                Ok(mut lista) => {
                    let _ = tx.send(EventoApp::Registro(format!(
                        "GOG: {} oferta(s) gratuita(s) activa(s).",
                        lista.len()
                    )));
                    activos.append(&mut lista);
                }
                Err(e) => {
                    let _ = tx.send(EventoApp::Registro(format!("Error en GOG: {e}")));
                }
            }

            if notificar {
                if let Ok(storage) = Storage::open() {
                    let notifier = Notifier::new(true);
                    for juego in &activos {
                        if !storage.is_already_handled(&juego.id) {
                            notifier.notify_detected(juego);
                        }
                    }
                }
            }

            let historial = cargar_historial();
            let _ = tx.send(EventoApp::BusquedaFinalizada {
                activos,
                proximos,
                historial,
            });
            ctx.request_repaint();
        });
    }

    fn iniciar_reclamo(&mut self) {
        if self.ocupado {
            return;
        }
        self.ocupado = true;
        self.estado_texto = "Reclamando disponibles...".to_string();
        self.agregar_registro("Ejecutando revisión y reclamo...");

        let client = self.client.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let notificar = self.config.notificaciones_activas;
        let abrir_epic = self.config.abrir_epic_en_navegador;
        let abrir_epic_app = self.config.abrir_epic_en_app;

        self.rt.spawn(async move {
            let epic = EpicDetector::new(client.clone());
            let steam = SteamDetector::new(client.clone());
            let gog = GogDetector::new(client.clone());
            let claimer = SteamClaimer::new(client.clone());
            let notifier = Notifier::new(notificar);

            let (epic_res, proximos_res, steam_res, gog_res) = tokio::join!(
                epic.fetch_free_games(),
                epic.fetch_upcoming_games(),
                steam.fetch_free_games(),
                gog.fetch_free_games()
            );

            let mut juegos = Vec::new();
            if let Ok(mut lista) = epic_res {
                juegos.append(&mut lista);
            }
            if let Ok(mut lista) = steam_res {
                juegos.append(&mut lista);
            }
            if let Ok(mut lista) = gog_res {
                juegos.append(&mut lista);
            }
            let proximos = proximos_res.unwrap_or_default();
            let activos = juegos.clone();

            let mut reclamados_steam = 0usize;
            let mut manuales_epic = 0usize;

            if let Ok(mut storage) = Storage::open() {
                let mut credenciales_steam = Storage::load_steam_credentials().ok();
                let mut steam_sesion_expirada = false;
                if let Some(creds) = credenciales_steam.as_ref() {
                    if matches!(claimer.verify_session(creds).await, Ok(false)) {
                        steam_sesion_expirada = true;
                        let _ = tx.send(EventoApp::SteamSesionExpirada);
                        let _ = tx.send(EventoApp::Registro(
                            "La sesión de Steam expiró. Vuelve a vincular tus cookies en Cuentas."
                                .to_string(),
                        ));
                        let _ = notifier.send(
                            "Sesión de Steam expirada",
                            "Actualiza tus cookies en Reclamalo -> Cuentas para seguir reclamando automáticamente.",
                        );
                    }
                }
                let steam_owned: Option<OwnedLibrary> = if !steam_sesion_expirada {
                    match credenciales_steam.as_ref() {
                        Some(creds) => claimer.fetch_owned_library(creds).await.ok(),
                        None => None,
                    }
                } else {
                    None
                };

                for juego in juegos {
                    if storage.is_already_handled(&juego.id) {
                        continue;
                    }

                    match juego.store {
                        Store::Steam => {
                            if steam_sesion_expirada {
                                continue;
                            }
                            let Some(creds) = credenciales_steam.as_ref() else {
                                let _ = tx.send(EventoApp::Registro(format!(
                                    "Steam ({}) pendiente: vincula tu cuenta en Cuentas.",
                                    juego.title
                                )));
                                notifier.notify_detected(&juego);
                                continue;
                            };

                            if steam_owned.as_ref().is_some_and(|lib| {
                                lib.owns_game(juego.app_id.as_deref(), juego.sub_id.as_deref())
                            }) {
                                let _ = storage.upsert_record(crear_registro(
                                    &juego,
                                    ClaimStatus::AlreadyOwned,
                                    Some("Detectado en userdata de Steam".to_string()),
                                ));
                                let _ = tx.send(EventoApp::Registro(format!(
                                    "Ya estaba en tu cuenta de Steam: {}",
                                    juego.title
                                )));
                                continue;
                            }

                            match claimer.claim_game(&juego, creds).await {
                                Ok(ClaimOutcome::Claimed) => {
                                    reclamados_steam += 1;
                                    notifier.notify_claimed(&juego);
                                    let _ = storage.upsert_record(crear_registro(
                                        &juego,
                                        ClaimStatus::Claimed,
                                        juego.sub_id.as_ref().map(|s| format!("subID={s}")),
                                    ));
                                    let _ = tx.send(EventoApp::Registro(format!(
                                        "Reclamado en Steam: {}",
                                        juego.title
                                    )));
                                }
                                Ok(ClaimOutcome::AlreadyOwned) => {
                                    let _ = storage.upsert_record(crear_registro(
                                        &juego,
                                        ClaimStatus::AlreadyOwned,
                                        Some("Ya en biblioteca".to_string()),
                                    ));
                                    let _ = tx.send(EventoApp::Registro(format!(
                                        "Ya estaba en tu cuenta de Steam: {}",
                                        juego.title
                                    )));
                                }
                                Err(e) => {
                                    let es_expirada = matches!(e, LootRadarError::SteamAuthExpired);
                                    let _ = storage.upsert_record(crear_registro(
                                        &juego,
                                        ClaimStatus::Failed,
                                        Some(e.to_string()),
                                    ));
                                    let _ = tx.send(EventoApp::Registro(format!(
                                        "Error al reclamar {}: {e}",
                                        juego.title
                                    )));
                                    if es_expirada && !steam_sesion_expirada {
                                        steam_sesion_expirada = true;
                                        let _ = tx.send(EventoApp::SteamSesionExpirada);
                                        let _ = notifier.send(
                                            "Sesión de Steam expirada",
                                            "Actualiza tus cookies en Reclamalo -> Cuentas.",
                                        );
                                    }
                                    credenciales_steam = Storage::load_steam_credentials().ok();
                                }
                            }
                        }
                        Store::Epic | Store::Gog => {
                            manuales_epic += 1;
                            notifier.notify_manual_action(&juego);
                            if abrir_epic {
                                if juego.store == Store::Epic && abrir_epic_app {
                                    if let Some(uri) = url_app_nativa(&juego) {
                                        abrir_url_sin_consola(&uri);
                                    }
                                } else if juego.url.starts_with("https://store.epicgames.com/")
                                    || juego.url.starts_with("https://www.gog.com/")
                                {
                                    abrir_url_sin_consola(&juego.url);
                                }
                            }
                            let _ = storage.upsert_record(crear_registro(
                                &juego,
                                ClaimStatus::ManualActionRequired,
                                Some("Notificado para reclamo en navegador".to_string()),
                            ));
                            let _ = tx.send(EventoApp::Registro(format!(
                                "{} ({}): requiere confirmación en navegador.",
                                juego.store, juego.title
                            )));
                        }
                    }
                }
            }

            let historial = cargar_historial();
            let _ = tx.send(EventoApp::ReclamoFinalizado {
                activos,
                proximos,
                historial,
                reclamados_steam,
                manuales_epic,
            });
            ctx.request_repaint();
        });
    }

    fn guardar_sesion_steam(&mut self) {
        if self.ocupado {
            return;
        }
        let sessionid = self.steam_sessionid.trim().to_string();
        let secure = self.steam_login_secure.trim().to_string();
        if sessionid.is_empty() || secure.is_empty() {
            self.mensaje_steam = Some((
                false,
                "Completa sessionid y steamLoginSecure (o usa Pegado rápido).".to_string(),
            ));
            return;
        }

        self.ocupado = true;
        self.estado_texto = "Validando Steam...".to_string();
        let client = self.client.clone();
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();

        self.rt.spawn(async move {
            let creds = SteamCredentials {
                sessionid,
                steam_login_secure: secure,
                saved_at: Utc::now(),
            };
            let claimer = SteamClaimer::new(client);
            let res = match claimer.verify_session(&creds).await {
                Ok(true) => match Storage::save_steam_credentials(&creds) {
                    Ok(()) => Ok(
                        "Cuenta vinculada y cifrada en el Administrador de Credenciales de Windows."
                            .to_string(),
                    ),
                    Err(e) => Err(format!("No se pudo guardar en Windows: {e}")),
                },
                Ok(false) => Err(
                    "Las cookies no corresponden a una sesión activa en store.steampowered.com."
                        .to_string(),
                ),
                Err(e) => Err(format!("Error de conexión con Steam: {e}")),
            };
            let _ = tx.send(EventoApp::ResultadoLoginSteam(res));
            ctx.request_repaint();
        });
    }

    fn marcar_como_reclamado(&mut self, juego: &FreeGame) {
        if let Ok(mut storage) = Storage::open() {
            let _ = storage.upsert_record(crear_registro(
                juego,
                ClaimStatus::Claimed,
                Some("Marcado por el usuario".to_string()),
            ));
            self.historial = cargar_historial();
            self.agregar_registro(format!("Marcado como reclamado: {}", juego.title));
            self.estado_texto = format!("{} guardado en Historial", juego.title);
        }
    }

    fn ocultar_juego(&mut self, juego: &FreeGame) {
        if !self.config.ocultos.iter().any(|k| k == &juego.id) {
            self.config.ocultos.push(juego.id.clone());
            let _ = Storage::save_config(&self.config);
        }
        if !self.juego_ya_reclamado(&juego.id) {
            if let Ok(mut storage) = Storage::open() {
                let _ = storage.upsert_record(crear_registro(
                    juego,
                    ClaimStatus::Ignored,
                    Some("Ocultado por el usuario".to_string()),
                ));
                self.historial = cargar_historial();
            }
        }
    }

    fn ocultar_reclamados(&mut self) {
        let mut changed = false;
        let ids: Vec<String> = self
            .juegos_activos
            .iter()
            .filter(|j| self.juego_ya_reclamado(&j.id))
            .map(|j| j.id.clone())
            .collect();
        for id in ids {
            if !self.config.ocultos.iter().any(|k| k == &id) {
                self.config.ocultos.push(id);
                changed = true;
            }
        }
        if changed {
            let _ = Storage::save_config(&self.config);
            self.agregar_registro("Juegos reclamados ocultados de Descubrir.");
        }
    }

    fn limpiar_historial_completo(&mut self) {
        if let Ok(mut storage) = Storage::open() {
            if storage.clear_history().is_ok() {
                self.historial.clear();
            }
        }
        if !self.config.ocultos.is_empty() {
            self.config.ocultos.clear();
            let _ = Storage::save_config(&self.config);
        }
        self.agregar_registro("Historial y lista de ocultos limpiados.");
        self.estado_texto = "Historial limpiado".to_string();
    }

    fn juego_ya_reclamado(&self, id: &str) -> bool {
        self.historial.iter().any(|r| {
            r.key == id
                && matches!(
                    r.status,
                    ClaimStatus::Claimed | ClaimStatus::AlreadyOwned
                )
        })
    }

    fn cerrar_sesion_steam(&mut self) {
        let res = Storage::delete_steam_credentials().map_err(|e| e.to_string());
        let _ = self.tx.send(EventoApp::SesionSteamCerrada(res));
    }

    fn procesar_eventos(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                EventoApp::Registro(linea) => self.agregar_registro(linea),
                EventoApp::BusquedaFinalizada {
                    activos,
                    proximos,
                    historial,
                } => {
                    self.juegos_activos = activos;
                    self.proximos_epic = proximos;
                    self.historial = historial;
                    self.ocupado = false;
                    self.estado_texto =
                        format!("Actualizado {}", Local::now().format("%H:%M"));
                }
                EventoApp::ReclamoFinalizado {
                    activos,
                    proximos,
                    historial,
                    reclamados_steam,
                    manuales_epic,
                } => {
                    self.juegos_activos = activos;
                    self.proximos_epic = proximos;
                    self.historial = historial;
                    self.ocupado = false;
                    self.estado_texto = format!(
                        "Listo ({reclamados_steam} Steam, {manuales_epic} Epic/GOG)"
                    );
                }
                EventoApp::ResultadoLoginSteam(res) => {
                    self.ocupado = false;
                    match res {
                        Ok(msg) => {
                            self.steam_conectado = true;
                            self.steam_pegado_rapido.zeroize();
                            self.steam_sessionid.zeroize();
                            self.steam_login_secure.zeroize();
                            self.mensaje_steam = Some((true, msg.clone()));
                            self.agregar_registro(msg);
                            self.estado_texto = "Steam vinculado".to_string();
                        }
                        Err(err) => {
                            self.mensaje_steam = Some((false, err.clone()));
                            self.agregar_registro(format!("Error en login Steam: {err}"));
                            self.estado_texto = "Error al validar".to_string();
                        }
                    }
                }
                EventoApp::SesionSteamCerrada(res) => match res {
                    Ok(()) => {
                        self.steam_conectado = false;
                        self.steam_pegado_rapido.zeroize();
                        self.steam_sessionid.zeroize();
                        self.steam_login_secure.zeroize();
                        self.mensaje_steam =
                            Some((true, "Sesión eliminada de Windows.".to_string()));
                        self.agregar_registro("Credenciales de Steam eliminadas.");
                    }
                    Err(e) => {
                        self.mensaje_steam = Some((false, format!("Error: {e}")));
                    }
                },
                EventoApp::SteamSesionExpirada => {
                    self.steam_conectado = false;
                    self.mensaje_steam = Some((
                        false,
                        "Tu sesión de Steam expiró. Vuelve a pegar sessionid y steamLoginSecure."
                            .to_string(),
                    ));
                    self.estado_texto = "Sesión de Steam expirada".to_string();
                }
            }
        }
    }

    fn actualizar_modo_automatico(&mut self) {
        if !self.auto_activo {
            self.proxima_revision = None;
            return;
        }

        let intervalo = Duration::from_secs(self.config.intervalo_horas.max(1) * 3600);
        let ahora = Instant::now();
        match self.proxima_revision {
            None => {
                self.proxima_revision = Some(ahora + intervalo);
            }
            Some(objetivo) if ahora >= objetivo && !self.ocupado => {
                self.proxima_revision = Some(ahora + intervalo);
                self.agregar_registro("Revisión automática programada...");
                self.iniciar_reclamo();
            }
            _ => {}
        }

        if let Some(objetivo) = self.proxima_revision {
            let segs = target_secs_left(objetivo, ahora);
            self.ctx.request_repaint_after(Duration::from_secs(1));
            if !self.ocupado {
                let h = segs / 3600;
                let m = (segs % 3600) / 60;
                let s = segs % 60;
                self.status_line_update(format!("Siguiente en {h:02}:{m:02}:{s:02}"));
            }
        }
    }

    fn status_line_update(&mut self, texto: String) {
        self.estado_texto = texto;
    }

    fn procesar_tray(&mut self, ctx: &egui::Context) {
        if self.tray_solicita_abrir.swap(false, Ordering::SeqCst) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if self.tray_solicita_salir.swap(false, Ordering::SeqCst) {
            self.cerrar_salir = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        let _ = (&self.tray_abrir_id, &self.tray_salir_id);
    }
}

fn crear_tray_icon(
    ctx: &egui::Context,
    solicita_abrir: &Arc<AtomicBool>,
    solicita_salir: &Arc<AtomicBool>,
) -> (Option<TrayIcon>, Option<MenuId>, Option<MenuId>) {
    let menu = Menu::new();
    let item_abrir = MenuItem::new("Abrir Reclamalo", true, None);
    let item_salir = MenuItem::new("Salir", true, None);
    let abrir_id = item_abrir.id().clone();
    let salir_id = item_salir.id().clone();
    let _ = menu.append(&item_abrir);
    let _ = menu.append(&item_salir);

    let icon = image::load_from_memory(LOGO_BYTES)
        .ok()
        .and_then(|img| {
            let rgba = img.into_rgba8();
            let (w, h) = rgba.dimensions();
            tray_icon::Icon::from_rgba(rgba.into_raw(), w, h).ok()
        });

    let mut builder = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("Reclamalo - Juegos gratis");
    if let Some(ic) = icon {
        builder = builder.with_icon(ic);
    }

    let Ok(tray) = builder.build() else {
        return (None, None, None);
    };

    let ctx_clone = ctx.clone();
    let abrir_flag = Arc::clone(solicita_abrir);
    let salir_flag = Arc::clone(solicita_salir);
    let abrir_id_clone = abrir_id.clone();
    let salir_id_clone = salir_id.clone();

    std::thread::spawn(move || loop {
        let mut wake = false;
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if matches!(
                ev,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                abrir_flag.store(true, Ordering::SeqCst);
                wake = true;
            }
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == abrir_id_clone {
                abrir_flag.store(true, Ordering::SeqCst);
                wake = true;
            } else if ev.id == salir_id_clone {
                salir_flag.store(true, Ordering::SeqCst);
                wake = true;
            }
        }
        if wake {
            ctx_clone.request_repaint();
        }
        std::thread::sleep(Duration::from_millis(120));
    });

    (Some(tray), Some(abrir_id), Some(salir_id))
}

fn target_secs_left(objetivo: Instant, ahora: Instant) -> u64 {
    objetivo.saturating_duration_since(ahora).as_secs()
}

impl eframe::App for ReclamaloApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.procesar_tray(ctx);
        if ctx.input(|i| i.viewport().close_requested()) && !self.cerrar_salir {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            return;
        }
        self.procesar_eventos();
        self.actualizar_modo_automatico();
        let tema = tema_desde_config(&self.config);

        egui::SidePanel::left("barra_lateral")
            .exact_width(220.0)
            .resizable(false)
            .frame(
                egui::Frame::none()
                    .fill(tema.bg_surface)
                    .inner_margin(egui::Margin::symmetric(14.0, 18.0))
                    .stroke(Stroke::new(1.0, tema.border)),
            )
            .show(ctx, |ui| {
                // Marca
                ui.horizontal(|ui| {
                    if let Some(tex) = &self.logo_textura {
                        ui.add(
                            egui::Image::new((tex.id(), Vec2::splat(34.0)))
                                .rounding(Rounding::same(7.0)),
                        );
                    }
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new("Reclamalo")
                                .size(19.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new("Juegos gratis")
                                .size(11.5)
                                .color(TEXT_MUTED),
                        );
                    });
                });

                ui.add_space(18.0);

                // Navegación
                nav_item(ui, &mut self.seccion_activa, Seccion::Descubrir, "Descubrir");
                nav_item(
                    ui,
                    &mut self.seccion_activa,
                    Seccion::Historial,
                    &format!("Historial ({})", self.historial.len()),
                );
                nav_item(ui, &mut self.seccion_activa, Seccion::Cuentas, "Cuentas");
                nav_item(ui, &mut self.seccion_activa, Seccion::Ajustes, "Ajustes");
                nav_item(ui, &mut self.seccion_activa, Seccion::Actividad, "Actividad");

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.set_width(ui.available_width());

                    let texto_auto = if self.auto_activo {
                        "Pausar automático"
                    } else {
                        "Activar automático"
                    };
                    if ui
                        .add_sized(
                            [ui.available_width(), 32.0],
                            egui::Button::new(RichText::new(texto_auto).size(12.5)),
                        )
                        .clicked()
                    {
                        self.auto_activo = !self.auto_activo;
                        if !self.auto_activo {
                            self.estado_texto = "Automático pausado".to_string();
                        }
                    }

                    ui.add_space(4.0);

                    if ui
                        .add_enabled_ui(!self.ocupado, |ui| {
                            ui.add_sized(
                                [ui.available_width(), 34.0],
                                egui::Button::new(
                                    RichText::new("Reclamar ahora")
                                        .color(Color32::BLACK)
                                        .strong(),
                                )
                                .fill(tema.acento),
                            )
                        })
                        .inner
                        .clicked()
                    {
                        self.iniciar_reclamo();
                    }

                    if ui
                        .add_enabled_ui(!self.ocupado, |ui| {
                            ui.add_sized(
                                [ui.available_width(), 32.0],
                                egui::Button::new("Buscar ahora"),
                            )
                        })
                        .inner
                        .clicked()
                    {
                        self.iniciar_busqueda();
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.add_space(6.0);

                    ui.horizontal(|ui| {
                        let color_punto = if self.ocupado {
                            STATUS_WARN
                        } else if self.auto_activo {
                            STATUS_OK
                        } else {
                            TEXT_MUTED
                        };
                        punto_estado(ui, color_punto);
                        ui.label(RichText::new(&self.estado_texto).size(12.0).color(TEXT_MUTED));
                    });

                    ui.horizontal(|ui| {
                        let color_steam = if self.steam_conectado {
                            STATUS_OK
                        } else {
                            STATUS_WARN
                        };
                        punto_estado(ui, color_steam);
                        let txt = if self.steam_conectado {
                            "Steam conectado"
                        } else {
                            "Steam sin vincular"
                        };
                        ui.label(RichText::new(txt).size(12.0).color(TEXT_MUTED));
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(tema.bg_window)
                    .inner_margin(egui::Margin::symmetric(26.0, 22.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| match self.seccion_activa {
                    Seccion::Descubrir => self.dibujar_descubrir(ui),
                    Seccion::Historial => self.dibujar_historial(ui),
                    Seccion::Cuentas => self.dibujar_cuentas(ui),
                    Seccion::Ajustes => self.dibujar_ajustes(ui),
                    Seccion::Actividad => self.dibujar_actividad(ui),
                });
            });

        if self.mostrar_guia_steam {
            self.dibujar_popup_guia_steam(ctx, &tema);
        }
    }
}

impl ReclamaloApp {
    fn dibujar_descubrir(&mut self, ui: &mut egui::Ui) {
        let tema = tema_desde_config(&self.config);

        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Disponibles ahora")
                        .size(20.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.label(
                    RichText::new("Ofertas temporales al 100% de descuento que quedan en tu cuenta para siempre.")
                        .size(13.0)
                        .color(TEXT_MUTED),
                );
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let hay_reclamados = self
                    .juegos_activos
                    .iter()
                    .any(|j| self.juego_ya_reclamado(&j.id) && !self.config.ocultos.contains(&j.id));
                if hay_reclamados && ui.button("Ocultar reclamados").clicked() {
                    self.ocultar_reclamados();
                }
            });
        });
        ui.add_space(12.0);

        let visibles: Vec<FreeGame> = self
            .juegos_activos
            .iter()
            .filter(|j| !self.config.ocultos.contains(&j.id))
            .cloned()
            .collect();

        if visibles.is_empty() {
            tarjeta(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(10.0);
                    if let Some(tex) = &self.empty_radar_textura {
                        ui.add(
                            egui::Image::new((tex.id(), Vec2::splat(112.0)))
                                .rounding(Rounding::same(12.0)),
                        );
                        ui.add_space(8.0);
                    }
                    ui.label(
                        RichText::new("No hay juegos gratis activos visibles en este momento")
                            .size(15.0)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );
                    ui.label(
                        RichText::new("Cuando aparezca uno en Steam, Epic Games o GOG, lo verás aquí.")
                            .size(12.5)
                            .color(TEXT_MUTED),
                    );
                    ui.add_space(10.0);
                });
            });
        } else {
            let mut a_marcar: Option<FreeGame> = None;
            let mut a_ocultar: Option<FreeGame> = None;

            for juego in &visibles {
                let ya_reclamado = self.juego_ya_reclamado(&juego.id);
                tarjeta(ui, |ui| {
                    ui.horizontal(|ui| {
                        // Logo fijo de la plataforma (alineado y centrado)
                        let icono_opt = match juego.store {
                            Store::Steam => self.icon_steam.as_ref(),
                            Store::Epic => self.icon_epic.as_ref(),
                            Store::Gog => self.icon_gog.as_ref(),
                        };
                        if let Some(tex) = icono_opt {
                            ui.add(
                                egui::Image::new((tex.id(), Vec2::splat(36.0)))
                                    .rounding(Rounding::same(8.0)),
                            );
                        } else {
                            let color_tienda = match juego.store {
                                Store::Epic => ACCENT_EPIC,
                                Store::Steam => ACCENT_STEAM,
                                Store::Gog => ACCENT_GOG,
                            };
                            etiqueta_sutil(ui, &juego.store.to_string(), color_tienda);
                        }
                        ui.add_space(6.0);

                        // Título, insignia DLC y subtítulo
                        ui.vertical(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(&juego.title)
                                        .size(14.5)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                if juego.is_dlc {
                                    etiqueta_sutil(ui, "DLC", STATUS_WARN);
                                }
                            });
                            let mut partes = vec![juego.store.to_string()];
                            if juego.is_dlc {
                                partes.push("Requiere juego base".to_string());
                            }
                            if let Some(orig) = &juego.original_price {
                                partes.push(format!("Antes {orig}"));
                            }
                            if let Some(fin) = juego.ends_at {
                                partes.push(format!("Hasta {}", formatear_fecha(fin)));
                            }
                            ui.label(RichText::new(partes.join("  ·  ")).size(12.0).color(TEXT_MUTED));
                        });

                        // Columnas de acción alineadas verticalmente a la derecha
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add_sized(
                                    [28.0, 28.0],
                                    egui::Button::new(RichText::new("✕").size(12.0).color(TEXT_MUTED)),
                                )
                                .on_hover_text("Ocultar de Disponibles ahora")
                                .clicked()
                            {
                                a_ocultar = Some(juego.clone());
                            }

                            if ui
                                .add_sized(
                                    [82.0, 28.0],
                                    egui::Button::new(RichText::new("Abrir web").size(12.5)),
                                )
                                .clicked()
                            {
                                abrir_url_sin_consola(&juego.url);
                            }

                            if let Some(uri) = url_app_nativa(juego) {
                                if ui
                                    .add_sized(
                                        [98.0, 28.0],
                                        egui::Button::new(RichText::new("Abrir en app").size(12.5)),
                                    )
                                    .clicked()
                                {
                                    abrir_url_sin_consola(&uri);
                                }
                            } else {
                                // Espacio reservado para alinear la columna de estado con Steam/Epic
                                ui.add_space(98.0 + ui.spacing().item_spacing.x);
                            }

                            if ya_reclamado {
                                ui.add_sized(
                                    [108.0, 28.0],
                                    egui::Button::new(
                                        RichText::new("Reclamado")
                                            .size(12.5)
                                            .strong()
                                            .color(Color32::BLACK),
                                    )
                                    .fill(STATUS_OK)
                                    .sense(egui::Sense::hover()),
                                );
                            } else if ui
                                .add_sized(
                                    [108.0, 28.0],
                                    egui::Button::new(
                                        RichText::new("Ya lo reclamé")
                                            .size(12.5)
                                            .strong()
                                            .color(Color32::BLACK),
                                    )
                                    .fill(tema.acento),
                                )
                                .clicked()
                            {
                                a_marcar = Some(juego.clone());
                            }
                        });
                    });
                });
                ui.add_space(6.0);
            }

            if let Some(juego) = a_marcar {
                self.marcar_como_reclamado(&juego);
            }
            if let Some(juego) = a_ocultar {
                self.ocultar_juego(&juego);
            }
        }

        ui.add_space(20.0);
        ui.label(
            RichText::new("Próximos en Epic Games")
                .size(17.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.add_space(8.0);

        if self.proximos_epic.is_empty() {
            tarjeta(ui, |ui| {
                ui.label(
                    RichText::new("No hay promociones futuras anunciadas todavía.")
                        .size(13.0)
                        .color(TEXT_MUTED),
                );
            });
        } else {
            for item in &self.proximos_epic {
                tarjeta(ui, |ui| {
                    ui.horizontal(|ui| {
                        etiqueta_sutil(ui, "Próximo", ACCENT_TEAL);
                        ui.label(
                            RichText::new(&item.title)
                                .size(14.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.hyperlink_to("Ver", &item.url);
                            ui.label(
                                RichText::new(format!("Inicia {}", formatear_fecha(item.starts_at)))
                                    .size(12.0)
                                    .color(TEXT_MUTED),
                            );
                        });
                    });
                });
                ui.add_space(6.0);
            }
        }
    }

    fn dibujar_historial(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Historial")
                    .size(20.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !self.historial.is_empty() && ui.button("Limpiar todo").clicked() {
                    self.limpiar_historial_completo();
                }
                ui.add_space(6.0);
                ui.selectable_value(&mut self.filtro_historial, FiltroHistorial::Gog, "GOG");
                ui.selectable_value(&mut self.filtro_historial, FiltroHistorial::Epic, "Epic Games");
                ui.selectable_value(&mut self.filtro_historial, FiltroHistorial::Steam, "Steam");
                ui.selectable_value(&mut self.filtro_historial, FiltroHistorial::Todos, "Todos");
            });
        });
        ui.add_space(10.0);

        let filtrados: Vec<&ClaimRecord> = self
            .historial
            .iter()
            .filter(|rec| match self.filtro_historial {
                FiltroHistorial::Todos => true,
                FiltroHistorial::Steam => rec.store == Store::Steam,
                FiltroHistorial::Epic => rec.store == Store::Epic,
                FiltroHistorial::Gog => rec.store == Store::Gog,
            })
            .collect();

        if filtrados.is_empty() {
            tarjeta(ui, |ui| {
                ui.label(
                    RichText::new("Aún no hay juegos registrados.")
                        .size(13.0)
                        .color(TEXT_MUTED),
                );
            });
            return;
        }

        for rec in filtrados {
            tarjeta(ui, |ui| {
                ui.horizontal(|ui| {
                    let color_estado = match rec.status {
                        ClaimStatus::Claimed => STATUS_OK,
                        ClaimStatus::AlreadyOwned => ACCENT_STEAM,
                        ClaimStatus::ManualActionRequired => STATUS_WARN,
                        ClaimStatus::Failed => STATUS_ERR,
                        ClaimStatus::Detected | ClaimStatus::Ignored => TEXT_MUTED,
                    };
                    etiqueta_sutil(ui, &rec.status.to_string(), color_estado);
                    ui.label(RichText::new(&rec.title).strong().color(TEXT_PRIMARY));
                    if rec.is_dlc {
                        etiqueta_sutil(ui, "DLC", STATUS_WARN);
                    }
                    ui.label(
                        RichText::new(rec.store.to_string())
                            .size(12.0)
                            .color(TEXT_MUTED),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.hyperlink_to("Enlace", &rec.url);
                        ui.label(
                            RichText::new(formatear_fecha(rec.updated_at))
                                .size(12.0)
                                .color(TEXT_MUTED),
                        );
                    });
                });
            });
            ui.add_space(6.0);
        }
    }

    fn dibujar_cuentas(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Cuentas")
                .size(20.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.label(
            RichText::new(
                "Tus credenciales se cifran localmente en el Administrador de Credenciales de Windows. Nunca se piden contraseñas.",
            )
            .size(13.0)
            .color(TEXT_MUTED),
        );
        ui.add_space(14.0);

        // Steam
        tarjeta(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Steam").size(16.0).strong().color(TEXT_PRIMARY));
                if self.steam_conectado {
                    etiqueta_sutil(ui, "Conectado", STATUS_OK);
                } else {
                    etiqueta_sutil(ui, "Sin vincular", STATUS_WARN);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.hyperlink_to("Abrir Steam (Web)", "https://store.steampowered.com/login/");
                    ui.add_space(8.0);
                    if ui.button("Abrir Steam (App)").clicked() {
                        abrir_url_sin_consola("steam://open/main");
                    }
                    ui.add_space(8.0);
                    if ui.button("¿Cómo vincular?").clicked() {
                        self.mostrar_guia_steam = true;
                        self.guia_recien_abierta = true;
                    }
                });
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Inicia sesión en Steam en tu navegador y pega tus cookies `sessionid` y `steamLoginSecure` (F12 -> Aplicación -> Cookies -> store.steampowered.com).",
                )
                .size(12.5)
                .color(TEXT_MUTED),
            );
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("Pegado rápido:").size(12.5).color(TEXT_MUTED));
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut self.steam_pegado_rapido)
                        .password(!self.mostrar_cookies)
                        .hint_text("Pega aquí: sessionid=...; steamLoginSecure=...")
                        .desired_width(420.0),
                );
                if resp.changed() {
                    if let Some((sid, sec)) = extraer_cookies_steam(&self.steam_pegado_rapido) {
                        self.steam_sessionid = sid;
                        self.steam_login_secure = sec;
                    }
                }
            });

            ui.add_space(6.0);
            egui::Grid::new("grid_steam")
                .num_columns(2)
                .spacing([12.0, 8.0])
                .show(ui, |ui| {
                    ui.label("sessionid");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.steam_sessionid)
                            .password(!self.mostrar_cookies)
                            .desired_width(360.0),
                    );
                    ui.end_row();

                    ui.label("steamLoginSecure");
                    ui.add(
                        egui::TextEdit::singleline(&mut self.steam_login_secure)
                            .password(!self.mostrar_cookies)
                            .desired_width(360.0),
                    );
                    ui.end_row();
                });

            ui.checkbox(&mut self.mostrar_cookies, "Mostrar texto");
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                if ui
                    .add_enabled(
                        !self.ocupado,
                        egui::Button::new(
                            RichText::new("Verificar y guardar")
                                .color(Color32::BLACK)
                                .strong(),
                        )
                        .fill(ACCENT_TEAL),
                    )
                    .clicked()
                {
                    self.guardar_sesion_steam();
                }

                if self.steam_conectado && ui.button("Desvincular").clicked() {
                    self.cerrar_sesion_steam();
                }
            });

            if let Some((ok, msg)) = &self.mensaje_steam {
                ui.add_space(6.0);
                ui.label(RichText::new(msg).color(if *ok { STATUS_OK } else { STATUS_ERR }));
            }
        });

        ui.add_space(12.0);

        // Epic Games
        tarjeta(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Epic Games Store")
                        .size(16.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                etiqueta_sutil(ui, "Asistido", ACCENT_EPIC);
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Epic Games exige verificación anti-bot (hCaptcha) al reclamar juegos gratuitos, por lo que no se puede automatizar sin navegador ni exponer tu cuenta. Reclamalo detecta los juegos al instante y te avisa para reclamarlos con tu sesión oficial.",
                )
                .size(12.5)
                .color(TEXT_MUTED),
            );
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Abrir Epic (App)").clicked() {
                    abrir_url_sin_consola("com.epicgames.launcher://store");
                }
                ui.add_space(10.0);
                ui.hyperlink_to("Abrir Epic (Web)", "https://store.epicgames.com/es-ES/free-games");
                ui.add_space(12.0);
                ui.hyperlink_to("Iniciar sesión en Epic", "https://www.epicgames.com/id/login");
            });
        });

        ui.add_space(12.0);

        // GOG.com
        tarjeta(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("GOG.com")
                        .size(16.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                etiqueta_sutil(ui, "Sin vincular cuenta", ACCENT_GOG);
            });
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "No necesitas vincular ninguna cuenta para GOG. Reclamalo detecta automáticamente los giveaways y ofertas al 100% de descuento y abre la página en tu navegador para que lo reclames con un clic.",
                )
                .size(12.5)
                .color(TEXT_MUTED),
            );
            ui.add_space(8.0);
            ui.hyperlink_to("Abrir GOG.com", "https://www.gog.com/en");
        });
    }

    fn dibujar_ajustes(&mut self, ui: &mut egui::Ui) {
        let tema = tema_desde_config(&self.config);
        ui.label(
            RichText::new("Ajustes y Apariencia")
                .size(20.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.label(
            RichText::new("Personaliza el tamaño del texto, colores, estilo de tarjetas y comportamiento automático.")
                .size(13.0)
                .color(TEXT_MUTED),
        );
        ui.add_space(14.0);

        let mut cambio_visual = false;
        let mut cambio_config = false;

        // Apariencia
        tarjeta(ui, |ui| {
            ui.label(
                RichText::new("Apariencia y Diseño")
                    .size(16.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(8.0);

            // Escala de texto
            ui.horizontal(|ui| {
                ui.label("Tamaño de texto:");
                if ui.button("A-").clicked() {
                    self.config.escala_texto = (self.config.escala_texto - 0.05).max(0.85);
                    cambio_visual = true;
                }
                if ui.button("Normal").clicked() {
                    self.config.escala_texto = 1.0;
                    cambio_visual = true;
                }
                if ui.button("A+").clicked() {
                    self.config.escala_texto = (self.config.escala_texto + 0.05).min(1.40);
                    cambio_visual = true;
                }
                ui.label(RichText::new(format!("{:.0}%", self.config.escala_texto * 100.0)).color(TEXT_MUTED));
            });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label("Fondo:");
                for (id, nombre) in [
                    ("oscuro", "Oscuro"),
                    ("grafito", "Grafito"),
                    ("oled", "Negro OLED"),
                    ("esmeralda", "Esmeralda"),
                ] {
                    if ui
                        .selectable_value(&mut self.config.tema_fondo, id.to_string(), nombre)
                        .changed()
                    {
                        cambio_visual = true;
                    }
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Color de acento:");
                for (id, nombre) in [
                    ("turquesa", "Turquesa"),
                    ("azul", "Azul"),
                    ("violeta", "Violeta"),
                    ("ambar", "Ámbar"),
                    ("verde", "Verde"),
                ] {
                    if ui
                        .selectable_value(&mut self.config.color_acento, id.to_string(), nombre)
                        .changed()
                    {
                        cambio_visual = true;
                    }
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Bordes:");
                for (val, nombre) in [(2.0f32, "Cuadrado"), (8.0f32, "Estándar"), (14.0f32, "Redondeado")] {
                    let selected = (self.config.radio_bordes - val).abs() < 0.5;
                    if ui.selectable_label(selected, nombre).clicked() {
                        self.config.radio_bordes = val;
                        cambio_visual = true;
                    }
                }
            });

            ui.add_space(6.0);
            if ui
                .checkbox(&mut self.config.diseno_compacto, "Diseño compacto (menos espaciado)")
                .changed()
            {
                cambio_visual = true;
            }

            ui.add_space(8.0);
            if ui.button("Restablecer apariencia").clicked() {
                self.config.escala_texto = 1.0;
                self.config.tema_fondo = "oscuro".to_string();
                self.config.color_acento = "turquesa".to_string();
                self.config.radio_bordes = 8.0;
                self.config.diseno_compacto = false;
                cambio_visual = true;
            }
        });

        ui.add_space(12.0);

        // Preferencias de funcionamiento
        tarjeta(ui, |ui| {
            ui.label(
                RichText::new("Comportamiento y Automatización")
                    .size(16.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(6.0);

            if ui
                .checkbox(&mut self.iniciar_con_windows, "Iniciar con Windows")
                .changed()
            {
                if let Ok(exe) = std::env::current_exe() {
                    if let Err(e) = Storage::set_windows_autostart(self.iniciar_con_windows, &exe) {
                        self.agregar_registro(format!("Error al configurar inicio: {e}"));
                        self.iniciar_con_windows = Storage::is_windows_autostart_enabled();
                    }
                }
            }

            if ui
                .checkbox(
                    &mut self.config.auto_activar_al_abrir,
                    "Buscar y reclamar automáticamente al abrir",
                )
                .changed()
            {
                cambio_config = true;
            }

            if ui
                .checkbox(
                    &mut self.config.notificaciones_activas,
                    "Notificaciones de Windows",
                )
                .changed()
            {
                cambio_config = true;
            }

            if ui
                .checkbox(
                    &mut self.config.abrir_epic_en_navegador,
                    "Abrir automáticamente al detectar juego en Epic Games y GOG",
                )
                .changed()
            {
                cambio_config = true;
            }

            if ui
                .checkbox(
                    &mut self.config.abrir_epic_en_app,
                    "Para Epic Games, abrir la app de PC en lugar del navegador",
                )
                .changed()
            {
                cambio_config = true;
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Frecuencia de revisión:");
                for h in [1u64, 3, 5, 6, 12, 24] {
                    if ui
                        .selectable_value(&mut self.config.intervalo_horas, h, format!("{h}h"))
                        .changed()
                    {
                        cambio_config = true;
                        self.proxima_revision = None;
                    }
                }
            });

            ui.add_space(8.0);
            if ui.button("Ver guía rápida de Steam").clicked() {
                self.mostrar_guia_steam = true;
                self.guia_recien_abierta = true;
            }
        });

        if cambio_visual {
            self.aplicar_tema_dinamico(&self.ctx.clone());
            let _ = Storage::save_config(&self.config);
        } else if cambio_config {
            let _ = Storage::save_config(&self.config);
        }
        let _ = tema;
    }

    fn dibujar_popup_guia_steam(&mut self, ctx: &egui::Context, tema: &TemaVisual) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.cerrar_guia_steam();
            return;
        }

        if self.guia_ventana_externa {
            let vp_id = egui::ViewportId::from_hash_of("guia_steam_externa");
            let mut cerrar = false;
            let mut volver_adentro = false;
            let mut ir_a_cuentas = false;
            let acento = tema.acento;
            let bg = tema.bg_elevated;

            ctx.show_viewport_immediate(
                vp_id,
                egui::ViewportBuilder::default()
                    .with_title("Cómo vincular Steam - Reclamalo")
                    .with_inner_size([410.0, 310.0])
                    .with_min_inner_size([340.0, 260.0])
                    .with_always_on_top(),
                |vp_ctx, _class| {
                    if vp_ctx.input(|i| i.viewport().close_requested()) {
                        cerrar = true;
                    }
                    egui::CentralPanel::default()
                        .frame(egui::Frame::none().fill(bg).inner_margin(egui::Margin::same(16.0)))
                        .show(vp_ctx, |ui| {
                            dibujar_contenido_guia_steam(
                                ui,
                                acento,
                                true,
                                &mut cerrar,
                                &mut volver_adentro,
                                &mut ir_a_cuentas,
                            );
                        });
                },
            );

            if ir_a_cuentas {
                self.seccion_activa = Seccion::Cuentas;
            }
            if volver_adentro {
                self.guia_ventana_externa = false;
                self.guia_recien_abierta = true;
            }
            if cerrar {
                self.cerrar_guia_steam();
            }
            return;
        }

        let mut abierto = self.mostrar_guia_steam;
        let mut cerrar = false;
        let mut sacar_afuera = false;
        let mut ir_a_cuentas = false;

        let win_resp = egui::Window::new("Cómo vincular Steam")
            .id(egui::Id::new("popup_guia_steam_win"))
            .open(&mut abierto)
            .collapsible(false)
            .resizable(false)
            .movable(true)
            .default_width(380.0)
            .default_pos(egui::pos2(260.0, 120.0))
            .frame(
                egui::Frame::none()
                    .fill(tema.bg_elevated)
                    .stroke(Stroke::new(1.5, tema.acento))
                    .rounding(Rounding::same(tema.radio.max(8.0)))
                    .shadow(egui::epaint::Shadow {
                        offset: Vec2::new(0.0, 8.0),
                        blur: 24.0,
                        spread: 2.0,
                        color: Color32::from_black_alpha(150),
                    })
                    .inner_margin(egui::Margin::same(16.0)),
            )
            .show(ctx, |ui| {
                ui.set_max_width(380.0);
                dibujar_contenido_guia_steam(
                    ui,
                    tema.acento,
                    false,
                    &mut cerrar,
                    &mut sacar_afuera,
                    &mut ir_a_cuentas,
                );
            });

        if ir_a_cuentas {
            self.seccion_activa = Seccion::Cuentas;
            self.cerrar_guia_steam();
            return;
        }
        if sacar_afuera {
            self.guia_ventana_externa = true;
            return;
        }
        if !abierto || cerrar {
            self.cerrar_guia_steam();
            return;
        }

        if self.guia_recien_abierta {
            self.guia_recien_abierta = false;
        } else if let Some(resp) = win_resp {
            if resp.response.clicked_elsewhere() {
                self.cerrar_guia_steam();
            }
        }
    }

    fn cerrar_guia_steam(&mut self) {
        self.mostrar_guia_steam = false;
        self.guia_ventana_externa = false;
        if !self.config.guia_steam_vista {
            self.config.guia_steam_vista = true;
            let _ = Storage::save_config(&self.config);
        }
    }

    fn dibujar_actividad(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Actividad")
                    .size(20.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Limpiar").clicked() {
                    self.registros.clear();
                }
            });
        });
        ui.add_space(10.0);

        tarjeta(ui, |ui| {
            if self.registros.is_empty() {
                ui.label(RichText::new("Sin actividad registrada.").color(TEXT_MUTED));
            } else {
                for linea in self.registros.iter().rev() {
                    ui.label(
                        RichText::new(linea)
                            .monospace()
                            .size(12.0)
                            .color(Color32::from_rgb(209, 213, 219)),
                    );
                }
            }
        });
    }
}

fn dibujar_contenido_guia_steam(
    ui: &mut egui::Ui,
    acento: Color32,
    es_externa: bool,
    cerrar: &mut bool,
    alternar_ventana: &mut bool,
    ir_a_cuentas: &mut bool,
) {
    ui.horizontal(|ui| {
        if ui
            .small_button(if es_externa {
                "Volver adentro"
            } else {
                "Sacar afuera"
            })
            .clicked()
        {
            *alternar_ventana = true;
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.small_button("✕").clicked() {
                *cerrar = true;
            }
        });
    });
    ui.add_space(4.0);
    ui.label(
        RichText::new(
            "Solo se hace una vez y nunca pedimos tu contraseña. Puedes arrastrar esta ventana o sacarla fuera.",
        )
        .size(12.0)
        .color(TEXT_MUTED),
    );
    ui.add_space(8.0);

    for (num, txt) in [
        (
            "1.",
            "Abre store.steampowered.com en tu navegador e inicia sesión normalmente.",
        ),
        (
            "2.",
            "Pulsa la tecla F12 en el navegador para abrir el panel lateral.",
        ),
        (
            "3.",
            "Ve a 'Aplicación' (o 'Almacenamiento' en Firefox) -> 'Cookies' -> store.steampowered.com.",
        ),
        (
            "4.",
            "Copia el valor de 'sessionid' y 'steamLoginSecure' y pégalos en 'Cuentas'.",
        ),
    ] {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(num).strong().color(acento));
            ui.label(RichText::new(txt).size(12.5).color(TEXT_PRIMARY));
        });
        ui.add_space(4.0);
    }

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui
            .add(
                egui::Button::new(
                    RichText::new("Ir a Cuentas")
                        .color(Color32::BLACK)
                        .strong(),
                )
                .fill(acento),
            )
            .clicked()
        {
            *ir_a_cuentas = true;
        }
        ui.hyperlink_to("Abrir Steam", "https://store.steampowered.com/login/");
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Entendido").clicked() {
                *cerrar = true;
            }
        });
    });
}

fn extraer_cookies_steam(raw: &str) -> Option<(String, String)> {
    let mut sessionid = None;
    let mut secure = None;
    for part in raw.split(';') {
        let trimmed = part.trim();
        if let Some(val) = trimmed.strip_prefix("sessionid=") {
            let v = val.trim();
            if !v.is_empty() {
                sessionid = Some(v.to_string());
            }
        } else if let Some(val) = trimmed.strip_prefix("steamLoginSecure=") {
            let v = val.trim();
            if !v.is_empty() {
                secure = Some(v.to_string());
            }
        }
    }
    match (sessionid, secure) {
        (Some(a), Some(b)) => Some((a, b)),
        _ => None,
    }
}

fn url_app_nativa(juego: &FreeGame) -> Option<String> {
    match juego.store {
        Store::Epic => {
            let path = juego
                .url
                .split("store.epicgames.com/")
                .nth(1)
                .map(|p| p.trim_start_matches('/'))
                .filter(|p| !p.is_empty())
                .unwrap_or("free-games");
            Some(format!("com.epicgames.launcher://store/{path}"))
        }
        Store::Steam => Some(match juego.app_id.as_deref() {
            Some(id) if !id.is_empty() => format!("steam://store/{id}"),
            _ => "steam://open/main".to_string(),
        }),
        Store::Gog => None,
    }
}

fn abrir_url_sin_consola(url: &str) {
    let mut cmd = std::process::Command::new("cmd");
    cmd.args(["/C", "start", "", url]);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    let _ = cmd.spawn();
}

fn cargar_icono_ventana() -> Option<egui::IconData> {
    let img = image::load_from_memory(LOGO_BYTES).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn cargar_textura(
    ctx: &egui::Context,
    nombre: &str,
    bytes: &[u8],
) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color_img = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture(nombre, color_img, egui::TextureOptions::LINEAR))
}

fn cargar_historial() -> Vec<ClaimRecord> {
    match Storage::open() {
        Ok(storage) => {
            let mut lista: Vec<ClaimRecord> = storage.records().cloned().collect();
            lista.sort_by_key(|b| std::cmp::Reverse(b.updated_at));
            lista
        }
        Err(_) => Vec::new(),
    }
}

fn crear_registro(game: &FreeGame, status: ClaimStatus, notes: Option<String>) -> ClaimRecord {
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

fn formatear_fecha(dt: DateTime<Utc>) -> String {
    dt.with_timezone(&Local).format("%d/%m/%Y %H:%M").to_string()
}

fn nav_item(ui: &mut egui::Ui, actual: &mut Seccion, destino: Seccion, texto: &str) {
    let seleccionada = *actual == destino;
    let fill = if seleccionada {
        BG_ELEVATED
    } else {
        Color32::TRANSPARENT
    };
    let text_color = if seleccionada {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    };

    let btn = egui::Button::new(RichText::new(texto).size(14.0).color(text_color))
        .fill(fill)
        .stroke(if seleccionada {
            Stroke::new(1.0, BORDER_SUBTLE)
        } else {
            Stroke::NONE
        })
        .min_size(Vec2::new(ui.available_width(), 34.0));

    if ui.add(btn).clicked() {
        *actual = destino;
    }
}

fn punto_estado(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
}

fn etiqueta_sutil(ui: &mut egui::Ui, texto: &str, color: Color32) {
    egui::Frame::none()
        .fill(color.linear_multiply(0.16))
        .stroke(Stroke::new(1.0, color.linear_multiply(0.45)))
        .rounding(Rounding::same(5.0))
        .inner_margin(egui::Margin::symmetric(8.0, 3.0))
        .show(ui, |ui| {
            ui.label(RichText::new(texto).size(11.0).color(color));
        });
}

fn tarjeta(ui: &mut egui::Ui, contenido: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::none()
        .fill(BG_SURFACE)
        .stroke(Stroke::new(1.0, BORDER_SUBTLE))
        .rounding(Rounding::same(8.0))
        .inner_margin(egui::Margin::same(14.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            contenido(ui);
        });
}
