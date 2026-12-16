<div align="center">
  <img src="assets/logo.png" alt="Reclamalo Logo" width="110" />
  <h1>Reclamalo</h1>
  <p><strong>Detector y reclamador local de juegos 100% gratis (Free-to-Keep) para Steam, Epic Games y GOG.</strong></p>

  <p>
    <img src="https://img.shields.io/badge/Rust-2021-orange?logo=rust" alt="Rust" />
    <img src="https://img.shields.io/badge/Windows-11-0078D6?logo=windows" alt="Windows 11" />
    <img src="https://img.shields.io/badge/100%25-Local%20y%20Privado-14b8a6" alt="100% Local" />
    <img src="https://img.shields.io/badge/License-GPLv3-blue.svg" alt="License: GPLv3" />
  </p>
</div>

---

**Reclamalo** es una aplicación de escritorio nativa para Windows escrita en **Rust** (`eframe` / `egui` + `tokio`), pensada para correr 100% en tu PC sin servidores intermedios, sin telemetría y sin exponer tus contraseñas.

Detecta promociones temporales con **100% de descuento (gratis para siempre)** —excluyendo juegos Free-to-Play permanentes, demos y contenido no reclamable— y reclama automáticamente en Steam o te avisa y abre el navegador para Epic Games y GOG.

---

## Características principales

| Tienda | Detección | Reclamo | ¿Requiere cuenta en la app? |
| :--- | :--- | :--- | :--- |
| **Steam** | API de búsqueda `-100%` + `appdetails` + pre-filtrado `userdata` | **Automático en segundo plano** (`addfreelicense`) | Sí, solo cookies de sesión (`sessionid` y `steamLoginSecure`) cifradas en Windows |
| **Epic Games** | API `freeGamesPromotions` + próximos lanzamientos gratis | **Asistido**: notificación + apertura en tu navegador oficial | No |
| **GOG.com** | Banner `#giveaway` + catálogo JSON al 100% de descuento | **Asistido**: notificación + apertura en tu navegador oficial | No |

- **Cero servidores externos:** todo se ejecuta en tu equipo.
- **Seguridad nativa en Windows:** tus cookies de Steam se guardan cifradas en el **Administrador de Credenciales de Windows** (`keyring`) y se limpian de la memoria RAM al destruirse (`zeroize`). Nunca se piden contraseñas ni se guardan credenciales en archivos de texto plano.
- **Resiliencia HTTP:** reintentos automáticos con *backoff exponencial* ante errores transitorios (`429`, `5xx`, timeouts) sin levantar navegadores pesados en segundo plano.
- **Interfaz personalizable:** apartado de **Ajustes** para cambiar tamaño de texto (`A-` / `Normal` / `A+`), paleta de fondo (*Oscuro*, *Grafito*, *Negro OLED*, *Esmeralda*), color de acento, redondeado de bordes, diseño compacto, frecuencia de revisión e inicio automático con Windows.
- **Historial local:** registro atómico en `%APPDATA%\reclamalo\claimed.json` para evitar reclamos o notificaciones duplicadas.

---

## Arquitectura y funcionamiento

```mermaid
flowchart LR
    A["Scheduler / UI (eframe + tokio)"] --> B["Detectores HTTP (reqwest)"]
    B --> C["SteamDetector (-100% + appdetails)"]
    B --> D["EpicDetector (freeGamesPromotions)"]
    B --> E["GogDetector (giveaway + catalog)"]
    C --> F{"¿Ya en userdata o claimed.json?"}
    F -- No --> G["SteamClaimer (addfreelicense)"]
    D --> H["Notificación Windows + Navegador"]
    E --> H
    G --> I["Storage (%APPDATA%\\reclamalo)"]
    H --> I
```

1. **Al abrir la aplicación**, consulta en paralelo las tres tiendas vía HTTPS (`reqwest` + `rustls`).
2. **Pre-filtrado inteligente:** en Steam consulta `dynamicstore/userdata/` para omitir juegos que ya posees antes de intentar reclamarlos; en Epic y GOG filtra únicamente ofertas activas con precio original mayor a 0 y precio final en 0.
3. **Persistencia local:** guarda únicamente el historial (`claimed.json`) y tus preferencias visuales (`config.json`) en `%APPDATA%\reclamalo\`.

<div align="center">
  <img src="assets/empty_radar.png" alt="Radar de Reclamalo" width="180" />
</div>

---

## Requisitos previos

- **Windows 10 / 11** (x64)
- **[Rust y Cargo](https://rustup.rs/)** (edición 2021 o superior)

---

## Instalación y compilación

1. Clona el repositorio:
   ```powershell
   git clone https://github.com/RicardoCejas/Reclamalo.git
   cd Reclamalo
   ```

2. Compila el ejecutable en modo release (sin ventana de consola):
   ```powershell
   cargo build --release --bin reclamalo-gui
   ```
   El ejecutable quedará en:
   ```text
   target\release\reclamalo-gui.exe
   ```

3. *(Opcional)* Si también quieres usar la versión de consola (CLI):
   ```powershell
   cargo build --release --bin reclamalo
   ```

---

## Cómo usarlo

### Interfaz gráfica (`reclamalo-gui.exe`)
1. Abre `target\release\reclamalo-gui.exe` (puedes crear un acceso directo en tu Escritorio).
2. Al iniciar, **Descubrir** buscará automáticamente los juegos gratis activos y los próximos de Epic Games.
3. Para activar el reclamo automático en **Steam**:
   - Ve a la pestaña **Cuentas** (puedes pulsar **"¿Cómo vincular?"** para abrir la guía paso a paso movible o en ventana aparte).
   - Inicia sesión en [store.steampowered.com](https://store.steampowered.com/login/) desde tu navegador.
   - Pulsa `F12` -> **Aplicación** (o *Almacenamiento* en Firefox) -> **Cookies** -> `https://store.steampowered.com`.
   - Copia `sessionid` y `steamLoginSecure`, pégalos en **Cuentas** y pulsa **Verificar y guardar**.
4. En **Ajustes** puedes configurar la frecuencia de revisión (1h a 24h), notificaciones de Windows, inicio automático con Windows, tamaño de texto y colores.

### Línea de comandos (`reclamalo.exe`)
```powershell
# Guardar cookies de Steam de forma segura en Windows Credential Manager
cargo run --bin reclamalo -- login-steam

# Consultar juegos gratis activos una sola vez
cargo run --bin reclamalo -- check

# Detectar y reclamar automáticamente
cargo run --bin reclamalo -- claim

# Ejecutar en segundo plano cada 6 horas
cargo run --bin reclamalo -- daemon --interval-hours 6

# Ver historial local
cargo run --bin reclamalo -- history
```

---

## Privacidad y seguridad

- Las cookies de Steam se almacenan **exclusivamente** en el Administrador de Credenciales de Windows (`keyring`), nunca en el código ni en archivos JSON.
- Los secretos en memoria implementan `Zeroize` al destruirse y se ocultan en logs (`Debug`).
- Todas las peticiones de red se realizan únicamente por HTTPS hacia los dominios oficiales de Steam, Epic Games y GOG.

---

## Licencia

Distribuido bajo la licencia **GNU General Public License v3.0 (GPL-3.0)**. Consulta el archivo [LICENSE](LICENSE) para más detalles.
