mod auth;
mod cierre;
mod cola;
mod contingencia;
mod escpos;
mod inventario;
mod licencia;
mod recibo;
mod tls;

use auth::{Rol, UsuarioAutenticado, COOKIE_SESION, DEFAULT_SESION_HORAS};
use axum::{
    extract::{Path, Query, Request, State},
    http::{header, HeaderValue, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use core_fiscal::{EstadoSar, Factura, LineaFactura, TasaIsv};
use db_sqlite::{AlmacenFiscal, Producto};
use rust_decimal::Decimal;
use sar_adapter::{
    construir_cliente_sar, construir_firmador, ConfigFirmador, ConfigSarHttp, FirmadorDocumento,
    ModoSar, SarClient,
};
use serde::{Deserialize, Serialize};
use std::{
    io::Write,
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration as StdDuration,
};
use uuid::Uuid;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LineaEntrada {
    codigo_producto: String,
    descripcion: String,
    cantidad: Decimal,
    precio_unitario: Decimal,
    tasa_isv: TasaIsv,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct EmitirRequest {
    rtn_emisor: String,
    serie: String,
    rtn_cliente: Option<String>,
    nombre_cliente: String,
    lineas: Vec<LineaEntrada>,
    #[serde(default)]
    direccion_cliente: Option<String>,
    #[serde(default)]
    forma_pago: Option<String>,
    #[serde(default)]
    plazo_pago: Option<String>,
    #[serde(default)]
    condiciones: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct AnularRequest {
    motivo: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ContingenciaRequest {
    activo: bool,
    #[serde(default)]
    motivo: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct LoginRequest {
    username: String,
    password: String,
}

#[derive(Debug, Clone, Deserialize)]
struct CrearUsuarioRequest {
    username: String,
    password: String,
    rol: String,
}

#[derive(Debug, Clone, Deserialize)]
struct ProductoRequest {
    codigo: String,
    descripcion: String,
    precio_unitario: Decimal,
    #[serde(default = "default_tasa")]
    tasa_isv: String,
    #[serde(default)]
    stock_actual: Decimal,
    #[serde(default)]
    stock_minimo: Decimal,
    #[serde(default = "default_true")]
    activo: bool,
}

fn default_tasa() -> String {
    "General".to_string()
}
fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
struct MovimientoRequest {
    codigo_producto: String,
    cantidad: Decimal,
    #[serde(default)]
    motivo: Option<String>,
    #[serde(default)]
    referencia: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct ProductosQuery {
    activos: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct StockQuery {
    bajo: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct MovimientosQuery {
    codigo: Option<String>,
    limite: Option<usize>,
}

#[derive(Debug, Clone, Serialize)]
struct EventoBitacora {
    timestamp: String,
    tipo: String,
    detalle: String,
}

#[derive(Debug, Clone, Serialize)]
struct FacturaRegistro {
    factura: Factura,
    subtotal: Decimal,
    isv_total: Decimal,
    total: Decimal,
    total_letras: String,
    exento_0: Decimal,
    gravado_15: Decimal,
    isv_15: Decimal,
    gravado_18: Decimal,
    isv_18: Decimal,
    bitacora: Vec<EventoBitacora>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ConfigCliente {
    nombre_comercial: String,
    rtn_emisor: String,
    serie: String,
    cai: String,
    rango_autorizado: String,
    fecha_limite_emision: String,
    db_path: String,
    puerto: u16,
    #[serde(default)]
    bind_addr: Option<String>,
    #[serde(default)]
    clave_acceso: Option<String>,
    #[serde(default)]
    clave_acceso_hash: Option<String>,
    #[serde(default)]
    sesion_secreto: Option<String>,
    #[serde(default)]
    modo_sar: Option<String>,
    #[serde(default)]
    sar_base_url: Option<String>,
    #[serde(default)]
    sar_api_token: Option<String>,
    #[serde(default)]
    sar_user_agent: Option<String>,
    #[serde(default)]
    sar_timeout_seg: Option<u64>,
    #[serde(default)]
    firmador_llave_path: Option<String>,
    #[serde(default)]
    firmador_password: Option<String>,
    #[serde(default)]
    direccion_emisor: Option<String>,
    #[serde(default)]
    giro_negocio: Option<String>,
    #[serde(default)]
    cai_contingencia: Option<String>,
    #[serde(default)]
    rango_contingencia: Option<String>,
    #[serde(default)]
    fecha_limite_contingencia: Option<String>,
    #[serde(default)]
    modo_contingencia: Option<bool>,
    #[serde(default)]
    motivo_contingencia: Option<String>,
    #[serde(default)]
    tls_cert_path: Option<String>,
    #[serde(default)]
    tls_key_path: Option<String>,
    #[serde(default)]
    printer: Option<serde_json::Value>,
}

impl Default for ConfigCliente {
    fn default() -> Self {
        Self {
            nombre_comercial: "Empresa Demo".to_string(),
            rtn_emisor: "08019999123456".to_string(),
            serie: "001-001-01".to_string(),
            cai: "PENDIENTE".to_string(),
            rango_autorizado: "PENDIENTE".to_string(),
            fecha_limite_emision: "PENDIENTE".to_string(),
            db_path: "facturacion_web.db".to_string(),
            puerto: 8080,
            bind_addr: None,
            clave_acceso: None,
            clave_acceso_hash: None,
            sesion_secreto: None,
            modo_sar: None,
            sar_base_url: None,
            sar_api_token: None,
            sar_user_agent: None,
            sar_timeout_seg: None,
            firmador_llave_path: None,
            firmador_password: None,
            direccion_emisor: None,
            giro_negocio: None,
            cai_contingencia: None,
            rango_contingencia: None,
            fecha_limite_contingencia: None,
            modo_contingencia: None,
            motivo_contingencia: None,
            tls_cert_path: None,
            tls_key_path: None,
            printer: None,
        }
    }
}

fn ruta_config() -> PathBuf {
    if let Ok(p) = std::env::var("CONFIG_PATH") {
        return PathBuf::from(p);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidato = dir.join("config.json");
            if candidato.exists() {
                return candidato;
            }
        }
    }
    PathBuf::from("config.json")
}

fn ruta_licencia() -> PathBuf {
    ruta_config()
        .parent()
        .map(|d| d.join("licencia.json"))
        .unwrap_or_else(|| PathBuf::from("licencia.json"))
}

fn resolver_db_path(db_path: &str) -> PathBuf {
    let p = std::path::Path::new(db_path);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        ruta_config()
            .parent()
            .map(|d| d.join(p))
            .unwrap_or_else(|| p.to_path_buf())
    }
}

fn resolver_rel_config(ruta: &str) -> PathBuf {
    let p = std::path::Path::new(ruta);
    if p.is_absolute() {
        p.to_path_buf()
    } else {
        ruta_config()
            .parent()
            .map(|d| d.join(p))
            .unwrap_or_else(|| p.to_path_buf())
    }
}

fn cargar_config() -> ConfigCliente {
    let ruta = ruta_config();
    match std::fs::read_to_string(&ruta) {
        Ok(contenido) => serde_json::from_str(&contenido).unwrap_or_else(|e| {
            eprintln!(
                "Advertencia: error leyendo {} ({e}). Usando valores por defecto.",
                ruta.display()
            );
            ConfigCliente::default()
        }),
        Err(_) => {
            println!(
                "No se encontró {}. Usando configuración por defecto (modo prueba).",
                ruta.display()
            );
            ConfigCliente::default()
        }
    }
}

fn modo_sar_de_config(config: &ConfigCliente) -> Result<ModoSar, String> {
    ModoSar::from_str(config.modo_sar.as_deref().unwrap_or("simulado"))
}

fn construir_clientes(
    config: &ConfigCliente,
) -> Result<(Box<dyn SarClient>, Box<dyn FirmadorDocumento>), String> {
    let modo = modo_sar_de_config(config)?;
    let config_http = if modo == ModoSar::Simulado {
        None
    } else {
        let base_url = config
            .sar_base_url
            .clone()
            .ok_or_else(|| "sar_base_url requerido cuando modo_sar != simulado".to_string())?;
        Some(ConfigSarHttp {
            base_url,
            api_token: config.sar_api_token.clone(),
            user_agent: config
                .sar_user_agent
                .clone()
                .unwrap_or_else(|| "api_server/0.1".to_string()),
            timeout_seg: config.sar_timeout_seg.unwrap_or(15),
        })
    };
    let sar = construir_cliente_sar(modo, config_http)?;
    let config_firm = if modo == ModoSar::Simulado {
        None
    } else {
        let ruta = config.firmador_llave_path.clone().ok_or_else(|| {
            "firmador_llave_path requerido cuando modo_sar != simulado".to_string()
        })?;
        Some(ConfigFirmador {
            llave_path: resolver_rel_config(&ruta).to_string_lossy().to_string(),
            password: config.firmador_password.clone(),
        })
    };
    let firmador = construir_firmador(modo, config_firm)?;
    Ok((sar, firmador))
}

fn estado_licencia_actual(config: &ConfigCliente) -> Option<licencia::EstadoLicencia> {
    if !licencia::licencia_configurada() {
        return None;
    }
    let ruta = ruta_licencia();
    match licencia::cargar_licencia_desde_archivo(&ruta) {
        Ok(l) => Some(licencia::evaluar(
            &l,
            licencia::LLAVE_PUBLICA_PROVEEDOR_B64,
            &config.rtn_emisor,
            Utc::now(),
        )),
        Err(e) => Some(licencia::EstadoLicencia::Suspendida(format!(
            "No se pudo leer {}: {e}",
            ruta.display()
        ))),
    }
}

struct AppState {
    almacen: Mutex<AlmacenFiscal>,
    sar: Box<dyn SarClient>,
    firmador: Box<dyn FirmadorDocumento>,
    config: ConfigCliente,
    contingencia: AtomicBool,
    motivo_contingencia: Mutex<Option<String>>,
    tls_activo: bool,
    secreto_sesion: Vec<u8>,
}

fn resolver_secreto_sesion(config: &ConfigCliente, ruta_db: &str) -> Vec<u8> {
    if let Some(s) = config
        .sesion_secreto
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return s.as_bytes().to_vec();
    }
    if let Some(h) = config
        .clave_acceso_hash
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return format!("sess:{h}:{ruta_db}").into_bytes();
    }
    let fallback = config.clave_acceso.as_deref().unwrap_or("dev-secret");
    format!("sess:{fallback}:{ruta_db}").into_bytes()
}

fn decodificar_base64(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut val = 0u32;
    let mut valb = -8i32;
    let mut out = Vec::new();

    for &b in input.as_bytes() {
        if b == b'=' {
            break;
        }
        if b.is_ascii_whitespace() {
            continue;
        }
        let idx = TABLE.iter().position(|&c| c == b)? as u32;
        val = (val << 6) | idx;
        valb += 6;
        if valb >= 0 {
            out.push(((val >> valb) & 0xFF) as u8);
            valb -= 8;
        }
    }
    Some(out)
}

fn construir_registro(almacen: &AlmacenFiscal, factura: Factura) -> Result<FacturaRegistro, String> {
    let (subtotal, isv_total, total) = factura.totales();
    let total_letras = factura.total_en_letras();
    let resumen = factura.resumen_isv();
    let eventos = almacen.obtener_bitacora(factura.id_interno)?;
    let bitacora = eventos
        .into_iter()
        .map(|e| EventoBitacora {
            timestamp: e.registrado_en,
            tipo: e.evento,
            detalle: e.detalle,
        })
        .collect();

    Ok(FacturaRegistro {
        factura,
        subtotal,
        isv_total,
        total,
        total_letras,
        exento_0: resumen.exento_0,
        gravado_15: resumen.gravado_15,
        isv_15: resumen.isv_15,
        gravado_18: resumen.gravado_18,
        isv_18: resumen.isv_18,
        bitacora,
    })
}

fn parsear_basic_credenciales(req: &Request) -> Option<(String, String)> {
    let header_val = req.headers().get(header::AUTHORIZATION)?.to_str().ok()?;
    let b64 = header_val.strip_prefix("Basic ")?;
    let bytes = decodificar_base64(b64)?;
    let cred = String::from_utf8(bytes).ok()?;
    let (u, p) = cred.split_once(':')?;
    Some((u.to_string(), p.to_string()))
}

fn validar_permiso_ruta(rol: Rol, method: &axum::http::Method, path: &str) -> bool {
    if path == "/api/usuarios" {
        return rol.puede_administrar_usuarios();
    }
    if path == "/api/contingencia" && method != axum::http::Method::GET {
        return rol.puede_contingencia();
    }
    if path.ends_with("/anular") {
        return rol.puede_anular();
    }
    if path == "/api/facturas" && method == axum::http::Method::POST {
        return rol.puede_emitir();
    }
    if path == "/api/productos" && method != axum::http::Method::GET {
        return rol.puede_gestionar_inventario();
    }
    if path.starts_with("/api/productos/") && method == axum::http::Method::DELETE {
        return rol.puede_gestionar_inventario();
    }
    if path.starts_with("/api/inventario/") && method != axum::http::Method::GET {
        return rol.puede_gestionar_inventario();
    }
    if path == "/api/cola/procesar" {
        return matches!(rol, Rol::Admin | Rol::Contador);
    }
    if path == "/api/contingencia/reporte" {
        return rol.puede_exportar();
    }
    true
}

async fn verificar_auth_y_roles(
    State(state): State<Arc<AppState>>,
    mut req: Request,
    next: Next,
) -> Response {
    let path = req.uri().path().to_string();
    if path == "/api/salud" || path == "/api/login" || path == "/api/logout" {
        return next.run(req).await;
    }

    let total_usuarios_activos = {
        let almacen = state.almacen.lock().unwrap();
        almacen.contar_usuarios_activos().unwrap_or(0)
    };

    if total_usuarios_activos > 0 {
        let cookie_hdr = req
            .headers()
            .get(header::COOKIE)
            .and_then(|v| v.to_str().ok());
        let token = auth::extraer_cookie(cookie_hdr, COOKIE_SESION);

        let usuario_opt: Option<UsuarioAutenticado> = if let Some(tok) = token {
            if let Some(payload) = auth::verificar_cookie_sesion(&tok, &state.secreto_sesion) {
                let almacen = state.almacen.lock().unwrap();
                if let Ok(Some(u)) = almacen.obtener_usuario_por_username(&payload.sub) {
                    if u.activo {
                        let rol_db = Rol::parse(&u.rol).unwrap_or(payload.rol);
                        Some(UsuarioAutenticado {
                            username: u.username,
                            rol: rol_db,
                            metodo: "cookie",
                        })
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        let usuario_opt = match usuario_opt {
            Some(u) => Some(u),
            None => {
                if let Some((user, pass)) = parsear_basic_credenciales(&req) {
                    let almacen = state.almacen.lock().unwrap();
                    if let Ok(Some(u)) = almacen.obtener_usuario_por_username(&user) {
                        if u.activo && auth::verificar_clave(&pass, &u.password_hash) {
                            let rol = Rol::parse(&u.rol).unwrap_or(Rol::Auditor);
                            Some(UsuarioAutenticado {
                                username: u.username,
                                rol,
                                metodo: "basic_db",
                            })
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            }
        };

        let Some(usuario) = usuario_opt else {
            if path == "/" {
                return Html(HTML_APP).into_response();
            }
            let mut res = (
                StatusCode::UNAUTHORIZED,
                Json(serde_json::json!({ "error": "Autenticación requerida." })),
            )
                .into_response();
            res.headers_mut().insert(
                header::WWW_AUTHENTICATE,
                HeaderValue::from_static("Basic realm=\"Facturacion Local HN\""),
            );
            return res;
        };

        if path != "/" && !validar_permiso_ruta(usuario.rol, req.method(), &path) {
            return (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": format!("Rol '{}' sin permiso para {} {}", usuario.rol.as_str(), req.method(), path)
                })),
            )
                .into_response();
        }

        req.extensions_mut().insert(usuario);
        return next.run(req).await;
    }

    let hash = state
        .config
        .clave_acceso_hash
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let plano = state
        .config
        .clave_acceso
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if hash.is_none() && plano.is_none() {
        req.extensions_mut().insert(UsuarioAutenticado {
            username: "local".to_string(),
            rol: Rol::Admin,
            metodo: "abierta",
        });
        return next.run(req).await;
    }
    let password_recibida = parsear_basic_credenciales(&req).map(|(_, pass)| pass);
    let autorizado = match (hash, plano) {
        (Some(h), _) => password_recibida
            .as_deref()
            .map(|p| auth::verificar_clave(p, h))
            .unwrap_or(false),
        (None, Some(p_esperada)) => password_recibida
            .as_deref()
            .map(|p| p == p_esperada)
            .unwrap_or(false),
        (None, None) => true,
    };
    if autorizado {
        req.extensions_mut().insert(UsuarioAutenticado {
            username: "admin_config".to_string(),
            rol: Rol::Admin,
            metodo: "basic_config",
        });
        return next.run(req).await;
    }
    let mut res = (
        StatusCode::UNAUTHORIZED,
        Json(serde_json::json!({ "error": "Autenticación requerida." })),
    )
        .into_response();
    res.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static("Basic realm=\"Facturacion Local HN\""),
    );
    res
}

fn valor_flag<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|pos| args.get(pos + 1))
        .map(|s| s.as_str())
        .filter(|s| !s.starts_with("--"))
}

fn parsear_fecha_inicio(s: &str) -> Option<DateTime<Utc>> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|ndt| DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc))
}

fn parsear_fecha_fin(s: &str) -> Option<DateTime<Utc>> {
    NaiveDate::parse_from_str(s, "%Y-%m-%d")
        .ok()
        .and_then(|d| d.and_hms_opt(23, 59, 59))
        .map(|ndt| DateTime::<Utc>::from_naive_utc_and_offset(ndt, Utc))
}

fn abrir_almacen_cli(config: &ConfigCliente) -> AlmacenFiscal {
    let ruta_db: String = std::env::var("WEB_UI_DB_PATH")
        .unwrap_or_else(|_| resolver_db_path(&config.db_path).to_string_lossy().to_string());
    match AlmacenFiscal::abrir(&ruta_db) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("No se pudo abrir la base SQLite '{}': {e}", ruta_db);
            std::process::exit(1);
        }
    }
}

fn ejecutar_usuario_crear(args: &[String]) {
    let username = match valor_flag(args, "--usuario-crear") {
        Some(u) => u,
        None => {
            eprintln!("Uso: web_ui.exe --usuario-crear <username> --rol <admin|cajero|contador|auditor>");
            std::process::exit(1);
        }
    };
    let rol_raw = valor_flag(args, "--rol").unwrap_or("cajero");
    let rol = match Rol::parse(rol_raw) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let clave = match rpassword::prompt_password("Contraseña del usuario: ") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Error leyendo contraseña: {e}");
            std::process::exit(1);
        }
    };
    let conf = match rpassword::prompt_password("Confirmar contraseña: ") {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Error leyendo confirmación: {e}");
            std::process::exit(1);
        }
    };
    if clave != conf || clave.trim().is_empty() {
        eprintln!("Contraseñas inválidas o no coinciden.");
        std::process::exit(1);
    }
    let hash = match auth::hash_clave(&clave) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    match almacen.crear_usuario(username, &hash, rol.as_str()) {
        Ok(u) => println!("Usuario creado: {} (rol: {})", u.username, u.rol),
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    }
}

fn ejecutar_usuario_listar() {
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    match almacen.listar_usuarios() {
        Ok(usuarios) => {
            if usuarios.is_empty() {
                println!("Sin usuarios registrados (usando Basic Auth de config.json).");
                return;
            }
            for u in usuarios {
                println!(
                    "  #{} | {} | rol={} | {} | creado={}",
                    u.id,
                    u.username,
                    u.rol,
                    if u.activo { "ACTIVO" } else { "INACTIVO" },
                    u.creado_en
                );
            }
        }
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    }
}

fn ejecutar_usuario_desactivar(args: &[String]) {
    let username = match valor_flag(args, "--usuario-desactivar") {
        Some(u) => u,
        None => {
            eprintln!("Falta username después de --usuario-desactivar");
            std::process::exit(1);
        }
    };
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    match almacen.desactivar_usuario(username) {
        Ok(_) => println!("Usuario '{username}' desactivado."),
        Err(e) => {
            eprintln!("Error: {e}");
            std::process::exit(1);
        }
    }
}

fn ejecutar_hash_clave() {
    let clave = match rpassword::prompt_password("Nueva clave para web_ui: ") {
        Ok(v) => v,
        Err(e) => { eprintln!("Error leyendo la clave: {e}"); std::process::exit(1); }
    };
    let confirmacion = match rpassword::prompt_password("Confirmar clave: ") {
        Ok(v) => v,
        Err(e) => { eprintln!("Error leyendo la confirmación: {e}"); std::process::exit(1); }
    };
    if clave != confirmacion { eprintln!("Las claves no coinciden."); std::process::exit(1); }
    if clave.trim().is_empty() { eprintln!("La clave no puede estar vacía."); std::process::exit(1); }
    match auth::hash_clave(&clave) {
        Ok(hash) => {
            println!();
            println!("Copia esta línea en config.json como \"clave_acceso_hash\":");
            println!();
            println!("{hash}");
            println!();
            println!("Luego elimina el campo \"clave_acceso\" (texto plano) del JSON.");
        }
        Err(e) => { eprintln!("Error generando el hash: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_verificar_clave() {
    let clave = match rpassword::prompt_password("Clave a verificar: ") {
        Ok(v) => v,
        Err(e) => { eprintln!("Error leyendo la clave: {e}"); std::process::exit(1); }
    };
    let cfg = cargar_config();
    let Some(hash) = cfg
        .clave_acceso_hash
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        eprintln!("config.json no tiene \"clave_acceso_hash\" configurado.");
        std::process::exit(1);
    };
    if auth::verificar_clave(&clave, hash) {
        println!("OK: la clave coincide con el hash de config.json.");
    } else {
        println!("NO: la clave NO coincide con el hash de config.json.");
        std::process::exit(1);
    }
}

fn ejecutar_generar_llaves(args: &[String]) {
    let carpeta = valor_flag(args, "--generar-llaves").unwrap_or("proveedor");
    let carpeta_path = std::path::Path::new(carpeta);
    if let Err(e) = std::fs::create_dir_all(carpeta_path) {
        eprintln!("No se pudo crear la carpeta '{}': {e}", carpeta_path.display());
        std::process::exit(1);
    }
    let (privada, publica) = licencia::generar_par_llaves();
    let ruta_priv = carpeta_path.join("llave_privada.b64");
    let ruta_pub = carpeta_path.join("llave_publica.b64");
    if let Err(e) = std::fs::write(&ruta_priv, format!("{privada}\n")) {
        eprintln!("No se pudo escribir la llave privada: {e}"); std::process::exit(1);
    }
    if let Err(e) = std::fs::write(&ruta_pub, format!("{publica}\n")) {
        eprintln!("No se pudo escribir la llave pública: {e}"); std::process::exit(1);
    }
    println!();
    println!("Llavero generado en: {}", carpeta_path.display());
    println!("  Privada: {}", ruta_priv.display());
    println!("  Pública: {}", ruta_pub.display());
    println!();
    println!("Pega esto en la constante `LLAVE_PUBLICA_PROVEEDOR_B64` en crates/web_ui/src/licencia.rs:");
    println!();
    println!("    pub const LLAVE_PUBLICA_PROVEEDOR_B64: &str = \"{publica}\";");
    println!();
}

fn ejecutar_generar_llave_firmador(args: &[String]) {
    let carpeta = valor_flag(args, "--generar-llave-firmador").unwrap_or("proveedor");
    let carpeta_path = std::path::Path::new(carpeta);
    match sar_adapter::generar_llaves_firmador_en(carpeta_path) {
        Ok(archivos) => {
            println!();
            println!("Llavero de firmador generado en: {}", carpeta_path.display());
            for a in archivos { println!("  {}", a.display()); }
        }
        Err(e) => { eprintln!("Error generando llavero de firmador: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_generar_cert_local(args: &[String]) {
    let carpeta = valor_flag(args, "--generar-cert-local").unwrap_or("tls");
    let carpeta_path = std::path::Path::new(carpeta);
    match tls::generar_cert_local(carpeta_path) {
        Ok((cert, key)) => {
            println!();
            println!("Certificado local autofirmado generado en: {}", carpeta_path.display());
            println!("  Cert: {}", cert.display());
            println!("  Key:  {}", key.display());
        }
        Err(e) => { eprintln!("Error generando certificado: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_firmar_licencia(args: &[String]) {
    let ruta_privada = match valor_flag(args, "--firmar-licencia") {
        Some(p) => p,
        None => { eprintln!("Falta la ruta de la llave privada después de --firmar-licencia"); std::process::exit(1); }
    };
    let rtn = match valor_flag(args, "--rtn") {
        Some(v) => v.to_string(),
        None => { eprintln!("Falta --rtn <rtn_emisor>"); std::process::exit(1); }
    };
    let nombre = valor_flag(args, "--nombre").unwrap_or("Cliente").to_string();
    let plan = valor_flag(args, "--plan").unwrap_or("mensual").to_string();
    let dias: i64 = valor_flag(args, "--dias").and_then(|s| s.parse().ok()).unwrap_or(30);
    let salida = valor_flag(args, "--salida").unwrap_or("licencia.json");
    let privada_b64 = match std::fs::read_to_string(ruta_privada) {
        Ok(c) => c.trim().to_string(),
        Err(e) => { eprintln!("No se pudo leer la llave privada '{}': {e}", ruta_privada); std::process::exit(1); }
    };
    let ahora = Utc::now();
    let vence = ahora + Duration::days(dias);
    let lic = licencia::Licencia {
        version: 1,
        rtn_emisor: rtn.clone(),
        nombre_comercial: nombre,
        plan,
        emitida_en: ahora.to_rfc3339(),
        vence_en: vence.to_rfc3339(),
        estado: "ACTIVA".to_string(),
        firma_b64: None,
    };
    let lic_firmada = match licencia::firmar_licencia(lic, &privada_b64) {
        Ok(l) => l,
        Err(e) => { eprintln!("Error firmando licencia: {e}"); std::process::exit(1); }
    };
    let json = serde_json::to_string_pretty(&lic_firmada).unwrap();
    if let Err(e) = std::fs::write(salida, format!("{json}\n")) {
        eprintln!("No se pudo escribir '{}': {e}", salida); std::process::exit(1);
    }
    println!("Licencia firmada escrita en: {salida}");
}

fn ejecutar_activar(args: &[String]) {
    let origen = match valor_flag(args, "--activar") {
        Some(p) => p,
        None => { eprintln!("Falta la ruta de la licencia firmada después de --activar"); std::process::exit(1); }
    };
    let destino = ruta_licencia();
    if let Some(parent) = destino.parent() { let _ = std::fs::create_dir_all(parent); }
    match std::fs::copy(origen, &destino) {
        Ok(_) => println!("Licencia instalada en: {}", destino.display()),
        Err(e) => { eprintln!("No se pudo copiar la licencia: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_estado_licencia() {
    let cfg = cargar_config();
    match estado_licencia_actual(&cfg) {
        None => println!("Licencia: DESACTIVADA (modo dev)"),
        Some(licencia::EstadoLicencia::Activa { vence_en }) => {
            println!("Licencia: ACTIVA | vence {}", vence_en.to_rfc3339())
        }
        Some(licencia::EstadoLicencia::Mora { vence_en }) => {
            println!("Licencia: MORA | vence {} | emisión bloqueada", vence_en.to_rfc3339())
        }
        Some(licencia::EstadoLicencia::Suspendida(m)) => {
            println!("Licencia: SUSPENDIDA | {m} | emisión bloqueada")
        }
    }
}

fn ejecutar_respaldar(args: &[String]) {
    let destino = match valor_flag(args, "--respaldar") {
        Some(p) => p,
        None => { eprintln!("Falta la ruta destino después de --respaldar"); std::process::exit(1); }
    };
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    let dest_path = std::path::Path::new(destino);
    if let Some(parent) = dest_path.parent() { let _ = std::fs::create_dir_all(parent); }
    if dest_path.exists() {
        eprintln!("El destino ya existe: {destino}. Usa otro nombre.");
        std::process::exit(1);
    }
    match almacen.respaldar_a(destino) {
        Ok(_) => println!("Respaldo OK: {destino}"),
        Err(e) => { eprintln!("Error en respaldo: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_exportar_cierre(args: &[String]) {
    let carpeta = match valor_flag(args, "--exportar-cierre") {
        Some(p) => p,
        None => { eprintln!("Falta la carpeta después de --exportar-cierre"); std::process::exit(1); }
    };
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    let empresa = cierre::DatosEmpresa {
        nombre_comercial: config.nombre_comercial.clone(),
        rtn_emisor: config.rtn_emisor.clone(),
        serie: config.serie.clone(),
        cai: config.cai.clone(),
        rango_autorizado: config.rango_autorizado.clone(),
        fecha_limite_emision: config.fecha_limite_emision.clone(),
    };
    let estado = estado_licencia_actual(&config);
    let ruta_lic = ruta_licencia();
    let lic_origen = if ruta_lic.exists() { Some(ruta_lic.as_path()) } else { None };
    let carpeta_path = std::path::Path::new(carpeta);
    match cierre::generar_cierre(&almacen, &empresa, estado.as_ref(), lic_origen, carpeta_path) {
        Ok(archivos) => {
            println!("Cierre generado en: {}", carpeta_path.display());
            for a in archivos { println!("  {}", a.display()); }
        }
        Err(e) => { eprintln!("Error generando cierre: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_modo_sar() {
    let config = cargar_config();
    match modo_sar_de_config(&config) {
        Ok(m) => println!("Modo SAR configurado: {}", m.etiqueta()),
        Err(e) => { eprintln!("Error: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_procesar_cola() {
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    let (sar, firmador) = match construir_clientes(&config) {
        Ok(x) => x,
        Err(e) => { eprintln!("Error construyendo cliente SAR: {e}"); std::process::exit(1); }
    };
    match cola::procesar_cola(&almacen, sar.as_ref(), firmador.as_ref()) {
        Ok(resumen) => println!(
            "Procesadas: {} | Aceptadas: {} | Rechazadas: {} | Errores: {} | Vencidas: {} | Omitidas(max): {}",
            resumen.procesadas, resumen.aceptadas, resumen.rechazadas, resumen.errores, resumen.vencidas, resumen.omitidas_max
        ),
        Err(e) => { eprintln!("Error procesando cola: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_recibo_html(args: &[String]) {
    let id_str = match valor_flag(args, "--recibo-html") {
        Some(v) => v,
        None => { eprintln!("Falta el UUID después de --recibo-html"); std::process::exit(1); }
    };
    let id = Uuid::parse_str(id_str).unwrap_or_else(|e| { eprintln!("UUID inválido: {e}"); std::process::exit(1); });
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    match almacen.obtener_factura(id) {
        Ok(Some(factura)) => println!(
            "{}",
            recibo::generar_html_recibo(
                &factura,
                &config.nombre_comercial,
                &config.cai,
                &config.rango_autorizado,
                &config.fecha_limite_emision,
            )
        ),
        _ => { eprintln!("Factura {id} no encontrada"); std::process::exit(1); }
    }
}

fn imprimir_factura(config: &ConfigCliente, factura: &Factura) -> Result<String, String> {
    let bytes = escpos::generar_bytes_escpos(
        factura,
        &config.nombre_comercial,
        &config.cai,
        &config.rango_autorizado,
        &config.fecha_limite_emision,
    );
    let printer = config.printer.as_ref();
    let tipo = printer.and_then(|p| p.get("tipo")).and_then(|v| v.as_str()).unwrap_or("archivo");
    match tipo {
        "consola" => {
            let texto = escpos::generar_texto_recibo(
                factura,
                &config.nombre_comercial,
                &config.cai,
                &config.rango_autorizado,
                &config.fecha_limite_emision,
            );
            print!("{texto}");
            Ok("consola".to_string())
        }
        "tcp" => {
            let host = printer.and_then(|p| p.get("host")).and_then(|v| v.as_str()).ok_or("printer.tcp requiere 'host'")?;
            let puerto = printer.and_then(|p| p.get("puerto")).and_then(|v| v.as_u64()).unwrap_or(9100) as u16;
            let addr = format!("{host}:{puerto}");
            let mut stream = TcpStream::connect(&addr).map_err(|e| format!("TCP {addr}: {e}"))?;
            let _ = stream.set_write_timeout(Some(StdDuration::from_secs(5)));
            stream.write_all(&bytes).map_err(|e| format!("TCP write: {e}"))?;
            stream.flush().ok();
            Ok(format!("tcp://{addr}"))
        }
        "com" => {
            let puerto = printer.and_then(|p| p.get("puerto")).and_then(|v| v.as_str()).ok_or("printer.com requiere 'puerto'")?;
            #[cfg(windows)]
            let ruta = format!(r"\\.\{puerto}");
            #[cfg(not(windows))]
            let ruta = format!("/dev/{puerto}");
            let mut f = std::fs::OpenOptions::new().write(true).open(&ruta).map_err(|e| format!("{ruta}: {e}"))?;
            f.write_all(&bytes).map_err(|e| format!("write {ruta}: {e}"))?;
            f.flush().ok();
            Ok(ruta)
        }
        "archivo" => {
            let ruta_cfg = printer.and_then(|p| p.get("ruta")).and_then(|v| v.as_str())
                .map(str::trim).filter(|s| !s.is_empty()).map(|s| s.to_string())
                .unwrap_or_else(|| format!("recibos\\{}-{}.prn", factura.serie.replace('/', "-"), factura.correlativo));
            let ruta = resolver_rel_config(&ruta_cfg);
            if let Some(parent) = ruta.parent() { let _ = std::fs::create_dir_all(parent); }
            std::fs::write(&ruta, &bytes).map_err(|e| format!("write {}: {e}", ruta.display()))?;
            Ok(ruta.display().to_string())
        }
        otro => Err(format!("printer.tipo desconocido: '{otro}'")),
    }
}

fn ejecutar_imprimir(args: &[String]) {
    let id_str = valor_flag(args, "--imprimir").unwrap_or_else(|| { eprintln!("Falta UUID"); std::process::exit(1); });
    let id = Uuid::parse_str(id_str).unwrap_or_else(|e| { eprintln!("UUID inválido: {e}"); std::process::exit(1); });
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    match almacen.obtener_factura(id) {
        Ok(Some(factura)) => match imprimir_factura(&config, &factura) {
            Ok(destino) => println!("Impreso OK -> {destino}"),
            Err(e) => { eprintln!("Error imprimiendo: {e}"); std::process::exit(1); }
        },
        _ => { eprintln!("Factura {id} no encontrada"); std::process::exit(1); }
    }
}

fn ejecutar_contingencia(args: &[String]) {
    let accion = valor_flag(args, "--contingencia").unwrap_or("status");
    let ruta = ruta_config();
    let contenido = std::fs::read_to_string(&ruta).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1); });
    let mut cfg: ConfigCliente = serde_json::from_str(&contenido).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1); });
    match accion {
        "on" => cfg.modo_contingencia = Some(true),
        "off" => cfg.modo_contingencia = Some(false),
        "status" => {
            println!("modo_contingencia: {:?}", cfg.modo_contingencia);
            return;
        }
        _ => { eprintln!("Uso: --contingencia on|off|status"); std::process::exit(1); }
    }
    let json = serde_json::to_string_pretty(&cfg).unwrap();
    let _ = std::fs::write(&ruta, format!("{json}\n"));
    println!("Contingencia actualizada en {}", ruta.display());
}

fn ejecutar_reporte_contingencia(args: &[String]) {
    let carpeta = valor_flag(args, "--reporte-contingencia").unwrap_or_else(|| { eprintln!("Falta carpeta"); std::process::exit(1); });
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    let facturas = almacen.listar_facturas_contingencia().unwrap_or_default();
    if facturas.is_empty() { println!("No hay facturas en contingencia."); return; }
    let empresa = contingencia::DatosEmpresa {
        nombre_comercial: config.nombre_comercial.clone(),
        rtn_emisor: config.rtn_emisor.clone(),
        serie: config.serie.clone(),
        cai_contingencia: config.cai_contingencia.clone().unwrap_or_else(|| "PENDIENTE".to_string()),
        rango_contingencia: config.rango_contingencia.clone().unwrap_or_else(|| "PENDIENTE".to_string()),
        fecha_limite_contingencia: config.fecha_limite_contingencia.clone().unwrap_or_else(|| "PENDIENTE".to_string()),
    };
    let carpeta_path = std::path::Path::new(carpeta);
    match contingencia::generar_reporte(&empresa, &facturas, carpeta_path) {
        Ok(archivos) => { for a in archivos { println!("  {}", a.display()); } }
        Err(e) => { eprintln!("Error: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_exportar_contabilidad(args: &[String]) {
    let carpeta = valor_flag(args, "--exportar-contabilidad").unwrap_or_else(|| { eprintln!("Falta carpeta"); std::process::exit(1); });
    let desde = valor_flag(args, "--desde").and_then(parsear_fecha_inicio);
    let hasta = valor_flag(args, "--hasta").and_then(parsear_fecha_fin);
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    let todas = almacen.listar_todas_facturas().unwrap_or_default();
    let filtradas = inventario::filtrar_por_rango(&todas, desde, hasta);
    if filtradas.is_empty() { println!("No hay facturas en el rango indicado."); return; }
    let empresa = inventario::DatosEmpresaContable {
        nombre_comercial: config.nombre_comercial.clone(),
        rtn_emisor: config.rtn_emisor.clone(),
        serie: config.serie.clone(),
    };
    let etiqueta = inventario::etiqueta_rango_archivo(desde, hasta);
    let carpeta_path = std::path::Path::new(carpeta);
    match inventario::generar_exportacion_contable(&empresa, &filtradas, carpeta_path, &etiqueta) {
        Ok(archivos) => { for a in archivos { println!("  {}", a.display()); } }
        Err(e) => { eprintln!("Error: {e}"); std::process::exit(1); }
    }
}

fn ejecutar_producto_list() {
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    if let Ok(ps) = almacen.listar_productos(false) {
        for p in ps {
            println!("  {} | {} | L {} | stock={}", p.codigo, p.descripcion, p.precio_unitario, p.stock_actual);
        }
    }
}

fn ejecutar_stock_bajo() {
    let config = cargar_config();
    let almacen = abrir_almacen_cli(&config);
    if let Ok(ps) = almacen.listar_productos_stock_bajo() {
        for p in ps {
            println!("  {} | {} | stock={} (min {})", p.codigo, p.descripcion, p.stock_actual, p.stock_minimo);
        }
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    if args.iter().any(|a| a == "--usuario-crear") { ejecutar_usuario_crear(&args); return; }
    if args.iter().any(|a| a == "--usuario-listar") { ejecutar_usuario_listar(); return; }
    if args.iter().any(|a| a == "--usuario-desactivar") { ejecutar_usuario_desactivar(&args); return; }
    if args.iter().any(|a| a == "--hash-clave") { ejecutar_hash_clave(); return; }
    if args.iter().any(|a| a == "--verificar-clave") { ejecutar_verificar_clave(); return; }
    if args.iter().any(|a| a == "--generar-llaves") { ejecutar_generar_llaves(&args); return; }
    if args.iter().any(|a| a == "--generar-llave-firmador") { ejecutar_generar_llave_firmador(&args); return; }
    if args.iter().any(|a| a == "--generar-cert-local") { ejecutar_generar_cert_local(&args); return; }
    if args.iter().any(|a| a == "--firmar-licencia") { ejecutar_firmar_licencia(&args); return; }
    if args.iter().any(|a| a == "--activar") { ejecutar_activar(&args); return; }
    if args.iter().any(|a| a == "--estado-licencia") { ejecutar_estado_licencia(); return; }
    if args.iter().any(|a| a == "--respaldar") { ejecutar_respaldar(&args); return; }
    if args.iter().any(|a| a == "--exportar-cierre") { ejecutar_exportar_cierre(&args); return; }
    if args.iter().any(|a| a == "--modo-sar") { ejecutar_modo_sar(); return; }
    if args.iter().any(|a| a == "--procesar-cola") { ejecutar_procesar_cola(); return; }
    if args.iter().any(|a| a == "--recibo-html") { ejecutar_recibo_html(&args); return; }
    if args.iter().any(|a| a == "--imprimir") { ejecutar_imprimir(&args); return; }
    if args.iter().any(|a| a == "--contingencia") { ejecutar_contingencia(&args); return; }
    if args.iter().any(|a| a == "--reporte-contingencia") { ejecutar_reporte_contingencia(&args); return; }
    if args.iter().any(|a| a == "--exportar-contabilidad") { ejecutar_exportar_contabilidad(&args); return; }
    if args.iter().any(|a| a == "--producto-list") { ejecutar_producto_list(); return; }
    if args.iter().any(|a| a == "--stock-bajo") { ejecutar_stock_bajo(); return; }

    let config = cargar_config();
    let ruta_db: String = std::env::var("WEB_UI_DB_PATH")
        .unwrap_or_else(|_| resolver_db_path(&config.db_path).to_string_lossy().to_string());
    let almacen = AlmacenFiscal::abrir(&ruta_db).expect("No se pudo abrir la base SQLite para web_ui");
    let puerto = config.puerto;

    let usuarios_activos = almacen.contar_usuarios_activos().unwrap_or(0);
    let secreto_sesion = resolver_secreto_sesion(&config, &ruta_db);

    let tls_cert_cfg = config.tls_cert_path.clone();
    let tls_key_cfg = config.tls_key_path.clone();
    let tls_activo = match (tls_cert_cfg.as_deref(), tls_key_cfg.as_deref()) {
        (Some(c), Some(k)) if !c.trim().is_empty() && !k.trim().is_empty() => true,
        _ => false,
    };

    let bind_ip: IpAddr = config.bind_addr.as_deref().map(str::trim).filter(|s| !s.is_empty())
        .unwrap_or("127.0.0.1").parse().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));

    let modo_sar = modo_sar_de_config(&config).unwrap_or_else(|e| { eprintln!("ERROR modo_sar: {e}"); std::process::exit(2); });
    let (sar, firmador) = construir_clientes(&config).unwrap_or_else(|e| { eprintln!("ERROR cliente SAR: {e}"); std::process::exit(2); });

    let initial_contingencia = config.modo_contingencia.unwrap_or(false);
    let initial_motivo = config.motivo_contingencia.clone();

    let state = Arc::new(AppState {
        almacen: Mutex::new(almacen),
        sar,
        firmador,
        config,
        contingencia: AtomicBool::new(initial_contingencia),
        motivo_contingencia: Mutex::new(initial_motivo),
        tls_activo,
        secreto_sesion,
    });

    let app = Router::new()
        .route("/", get(index))
        .route("/api/salud", get(salud))
        .route("/api/login", post(login_http))
        .route("/api/logout", post(logout_http))
        .route("/api/sesion", get(sesion_http))
        .route("/api/usuarios", get(listar_usuarios_http).post(crear_usuario_http))
        .route("/api/config", get(obtener_config))
        .route("/api/facturas", get(listar_facturas).post(emitir_factura))
        .route("/api/facturas/:id/anular", post(anular_factura))
        .route("/api/facturas/:id/imprimir", post(imprimir_factura_http))
        .route("/api/facturas/:id/recibo-html", get(recibo_html_http))
        .route("/api/cola/procesar", post(procesar_cola_http))
        .route("/api/cola/pendientes", get(listar_cola_pendientes))
        .route("/api/contingencia", get(contingencia_get).post(contingencia_post))
        .route("/api/contingencia/reporte", post(contingencia_reporte_http))
        .route("/api/productos", get(listar_productos_http).post(crear_producto_http))
        .route("/api/productos/:codigo", axum::routing::delete(eliminar_producto_http))
        .route("/api/inventario/entrada", post(inventario_entrada_http))
        .route("/api/inventario/salida", post(inventario_salida_http))
        .route("/api/inventario/ajuste", post(inventario_ajuste_http))
        .route("/api/inventario/stock", get(inventario_stock_http))
        .route("/api/inventario/movimientos", get(inventario_movimientos_http))
        .layer(middleware::from_fn_with_state(state.clone(), verificar_auth_y_roles))
        .with_state(state);

    let addr = SocketAddr::new(bind_ip, puerto);
    let esquema = if tls_activo { "https" } else { "http" };
    println!(
        "web_ui escuchando en {esquema}://{addr} | Usuarios activos: {usuarios_activos} | Modo SAR: {} | TLS: {}",
        modo_sar.etiqueta(),
        if tls_activo { "ACTIVO" } else { "INACTIVO" },
    );

    if tls_activo {
        let cert_path = resolver_rel_config(tls_cert_cfg.as_deref().unwrap());
        let key_path = resolver_rel_config(tls_key_cfg.as_deref().unwrap());
        if let Err(e) = tls::validar_cert_key(&cert_path, &key_path) {
            eprintln!("ERROR TLS: {e}");
            std::process::exit(2);
        }
        let rustls_config = axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert_path, &key_path)
            .await
            .expect("ERROR cargando TLS");
        axum_server::bind_rustls(addr, rustls_config)
            .serve(app.into_make_service())
            .await
            .expect("Error ejecutando web_ui HTTPS");
    } else {
        let listener = tokio::net::TcpListener::bind(addr).await.expect("No se pudo enlazar");
        axum::serve(listener, app).await.expect("Error ejecutando web_ui");
    }
}

async fn login_http(
    State(state): State<Arc<AppState>>,
    Json(req): Json<LoginRequest>,
) -> impl IntoResponse {
    let usuario_opt = {
        let almacen = state.almacen.lock().unwrap();
        almacen.obtener_usuario_por_username(&req.username).ok().flatten()
    };
    let Some(u) = usuario_opt else {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": "Credenciales inválidas" }))).into_response();
    };
    if !u.activo || !auth::verificar_clave(&req.password, &u.password_hash) {
        return (StatusCode::UNAUTHORIZED, Json(serde_json::json!({ "error": "Credenciales inválidas" }))).into_response();
    }
    let rol = Rol::parse(&u.rol).unwrap_or(Rol::Auditor);
    let token = match auth::firmar_cookie_sesion(&u.username, rol, &state.secreto_sesion, DEFAULT_SESION_HORAS) {
        Ok(t) => t,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    };
    let max_age = DEFAULT_SESION_HORAS * 3600;
    let secure_flag = if state.tls_activo { "; Secure" } else { "" };
    let cookie_val = format!("{COOKIE_SESION}={token}; HttpOnly; SameSite=Lax; Path=/; Max-Age={max_age}{secure_flag}");
    let mut res = Json(serde_json::json!({
        "ok": true,
        "username": u.username,
        "rol": rol.as_str(),
    }))
    .into_response();
    if let Ok(hv) = HeaderValue::from_str(&cookie_val) {
        res.headers_mut().insert(header::SET_COOKIE, hv);
    }
    res
}

async fn logout_http(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let secure_flag = if state.tls_activo { "; Secure" } else { "" };
    let cookie_val = format!("{COOKIE_SESION}=; HttpOnly; SameSite=Lax; Path=/; Max-Age=0{secure_flag}");
    let mut res = Json(serde_json::json!({ "ok": true })).into_response();
    if let Ok(hv) = HeaderValue::from_str(&cookie_val) {
        res.headers_mut().insert(header::SET_COOKIE, hv);
    }
    res
}

async fn sesion_http(req: Request) -> impl IntoResponse {
    if let Some(u) = req.extensions().get::<UsuarioAutenticado>() {
        Json(serde_json::json!({
            "autenticado": true,
            "username": u.username,
            "rol": u.rol.as_str(),
            "metodo": u.metodo,
        }))
    } else {
        Json(serde_json::json!({ "autenticado": false }))
    }
}

async fn listar_usuarios_http(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let almacen = state.almacen.lock().unwrap();
    match almacen.listar_usuarios() {
        Ok(us) => Json(us).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn crear_usuario_http(
    State(state): State<Arc<AppState>>,
    Json(req): Json<CrearUsuarioRequest>,
) -> impl IntoResponse {
    let rol = match Rol::parse(&req.rol) {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    };
    if req.password.trim().len() < 6 {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "Contraseña mínima de 6 caracteres" }))).into_response();
    }
    let hash = match auth::hash_clave(&req.password) {
        Ok(h) => h,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    };
    let almacen = state.almacen.lock().unwrap();
    match almacen.crear_usuario(&req.username, &hash, rol.as_str()) {
        Ok(u) => (StatusCode::CREATED, Json(u)).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn salud(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let cont_activo = state.contingencia.load(Ordering::SeqCst);
    let cont_motivo = state.motivo_contingencia.lock().unwrap().clone();
    let usuarios_activos = state.almacen.lock().unwrap().contar_usuarios_activos().unwrap_or(0);
    Json(serde_json::json!({
        "ok": true,
        "persistencia": "sqlite_wal",
        "modo": "SIMULADO_PENDIENTE_HOMOLOGACION_SAR",
        "usuarios_activos": usuarios_activos,
        "contingencia": { "activo": cont_activo, "motivo": cont_motivo },
        "tls": { "activo": state.tls_activo }
    }))
}

async fn obtener_config(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let mut cfg = state.config.clone();
    cfg.clave_acceso = None;
    cfg.clave_acceso_hash = None;
    cfg.sesion_secreto = None;
    cfg.sar_api_token = None;
    cfg.firmador_password = None;
    Json(cfg)
}

async fn index() -> Html<&'static str> { Html(HTML_APP) }

async fn listar_facturas(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let almacen = state.almacen.lock().unwrap();
    let facturas = match almacen.listar_facturas(200) {
        Ok(f) => f,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    };
    let mut salida = Vec::with_capacity(facturas.len());
    for f in facturas {
        match construir_registro(&almacen, f) {
            Ok(reg) => salida.push(reg),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
        }
    }
    Json(salida).into_response()
}

async fn emitir_factura(
    State(state): State<Arc<AppState>>,
    req_ext: Request,
) -> impl IntoResponse {
    let actor = req_ext
        .extensions()
        .get::<UsuarioAutenticado>()
        .map(|u| format!("{} ({})", u.username, u.rol.as_str()))
        .unwrap_or_else(|| "sistema".to_string());
    let body_bytes = match axum::body::to_bytes(req_ext.into_body(), 1024 * 1024).await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e.to_string() }))).into_response(),
    };
    let req: EmitirRequest = match serde_json::from_slice(&body_bytes) {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e.to_string() }))).into_response(),
    };

    if let Some(estado) = estado_licencia_actual(&state.config) {
        if !estado.permite_emitir() {
            return (StatusCode::PAYMENT_REQUIRED, Json(serde_json::json!({ "error": "Licencia no permite emitir" }))).into_response();
        }
    }
    if req.lineas.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "Debe incluir al menos una línea." }))).into_response();
    }

    let lineas: Vec<LineaFactura> = req.lineas.into_iter().map(|l| LineaFactura {
        codigo_producto: l.codigo_producto,
        descripcion: l.descripcion,
        cantidad: l.cantidad,
        precio_unitario: l.precio_unitario,
        tasa_isv: l.tasa_isv,
    }).collect();

    let id_interno = Uuid::new_v4();
    let en_contingencia = state.contingencia.load(Ordering::SeqCst);
    let (cai_used, rango_used, limite_used, tipo_dte) = if en_contingencia {
        (
            state.config.cai_contingencia.clone().unwrap_or_else(|| state.config.cai.clone()),
            state.config.rango_contingencia.clone().unwrap_or_else(|| state.config.rango_autorizado.clone()),
            state.config.fecha_limite_contingencia.clone().unwrap_or_else(|| state.config.fecha_limite_emision.clone()),
            Some("02".to_string()),
        )
    } else {
        (
            state.config.cai.clone(),
            state.config.rango_autorizado.clone(),
            state.config.fecha_limite_emision.clone(),
            Some("01".to_string()),
        )
    };

    let mut factura = Factura {
        id_interno,
        serie: req.serie,
        correlativo: 0,
        fecha_emision: Utc::now(),
        rtn_emisor: req.rtn_emisor,
        rtn_cliente: req.rtn_cliente.filter(|s| !s.trim().is_empty()),
        nombre_cliente: req.nombre_cliente,
        lineas,
        estado_sar: EstadoSar::PendienteEnvio,
        caee: None,
        nombre_emisor: Some(state.config.nombre_comercial.clone()),
        cai_emisor: Some(cai_used),
        rango_autorizado: Some(rango_used),
        fecha_limite_emision: Some(limite_used),
        url_validacion: None,
        direccion_emisor: state.config.direccion_emisor.clone(),
        giro_negocio: state.config.giro_negocio.clone(),
        direccion_cliente: req.direccion_cliente.filter(|s| !s.trim().is_empty()),
        forma_pago: req.forma_pago.filter(|s| !s.trim().is_empty()),
        plazo_pago: req.plazo_pago.filter(|s| !s.trim().is_empty()),
        condiciones: req.condiciones.filter(|s| !s.trim().is_empty()),
        tipo_dte,
    };

    {
        let almacen = state.almacen.lock().unwrap();
        if let Err(e) = almacen.registrar_factura_con_correlativo(&mut factura) {
            return (StatusCode::CONFLICT, Json(serde_json::json!({ "error": e }))).into_response();
        }
        let _ = almacen.descontar_stock_por_factura(&factura);
    }

    let payload = serde_json::to_string(&factura).unwrap_or_default();
    let firma = state.firmador.firmar_payload(&payload).unwrap_or_default();
    let state_sar = state.clone();
    let factura_sar = factura.clone();
    let firma_sar = firma.clone();
    let sar_result = tokio::task::spawn_blocking(move || state_sar.sar.emitir_factura(&factura_sar, &firma_sar))
        .await
        .unwrap_or_else(|e| Err(format!("Tarea SAR falló: {e}")));

    let almacen = state.almacen.lock().unwrap();
    match sar_result {
        Ok(resp) if resp.aceptado => {
            let caee = resp.caee.unwrap_or_else(|| format!("SIM-{id_interno}"));
            let _ = almacen.marcar_aceptada(id_interno, &caee, resp.url_validacion.as_deref());
        }
        Ok(resp) => { let _ = almacen.registrar_error_envio(id_interno, &resp.mensaje); }
        Err(err) => { let _ = almacen.registrar_error_envio(id_interno, &err); }
    }
    let _ = actor;

    let factura_actual = almacen.obtener_factura(id_interno).ok().flatten().unwrap_or(factura);
    match construir_registro(&almacen, factura_actual) {
        Ok(reg) => (StatusCode::CREATED, Json(reg)).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn anular_factura(
    State(state): State<Arc<AppState>>,
    Path(id): Path<Uuid>,
    req_ext: Request,
) -> impl IntoResponse {
    let actor = req_ext
        .extensions()
        .get::<UsuarioAutenticado>()
        .map(|u| format!("{} ({})", u.username, u.rol.as_str()))
        .unwrap_or_else(|| "sistema".to_string());
    let body_bytes = match axum::body::to_bytes(req_ext.into_body(), 64 * 1024).await {
        Ok(b) => b,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e.to_string() }))).into_response(),
    };
    let req: AnularRequest = match serde_json::from_slice(&body_bytes) {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e.to_string() }))).into_response(),
    };

    let factura = {
        let almacen = state.almacen.lock().unwrap();
        match almacen.obtener_factura(id) {
            Ok(Some(f)) => f,
            Ok(None) => return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "Factura no encontrada." }))).into_response(),
            Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
        }
    };
    if matches!(factura.estado_sar, EstadoSar::Anulado) {
        return (StatusCode::CONFLICT, Json(serde_json::json!({ "error": "Factura ya anulada." }))).into_response();
    }
    if Utc::now() - factura.fecha_emision > Duration::hours(24) {
        return (StatusCode::CONFLICT, Json(serde_json::json!({ "error": "Excedió ventana de 24 horas." }))).into_response();
    }
    let motivo = req.motivo.trim();
    if motivo.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": "Debe indicar un motivo." }))).into_response();
    }
    let detalle_audit = format!("{motivo} | por: {actor}");
    let actualizada = {
        let almacen = state.almacen.lock().unwrap();
        if let Err(e) = almacen.marcar_anulada(id, &detalle_audit) {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response();
        }
        almacen.obtener_factura(id).ok().flatten().unwrap_or(factura)
    };
    let almacen = state.almacen.lock().unwrap();
    match construir_registro(&almacen, actualizada) {
        Ok(reg) => Json(reg).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn imprimir_factura_http(State(state): State<Arc<AppState>>, Path(id): Path<Uuid>) -> impl IntoResponse {
    let factura = {
        let almacen = state.almacen.lock().unwrap();
        match almacen.obtener_factura(id) {
            Ok(Some(f)) => f,
            _ => return (StatusCode::NOT_FOUND, Json(serde_json::json!({ "error": "Factura no encontrada." }))).into_response(),
        }
    };
    let state_imp = state.clone();
    match tokio::task::spawn_blocking(move || imprimir_factura(&state_imp.config, &factura)).await {
        Ok(Ok(destino)) => Json(serde_json::json!({ "ok": true, "destino": destino })).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn recibo_html_http(State(state): State<Arc<AppState>>, Path(id): Path<Uuid>) -> impl IntoResponse {
    let factura = {
        let almacen = state.almacen.lock().unwrap();
        match almacen.obtener_factura(id) {
            Ok(Some(f)) => f,
            _ => return (StatusCode::NOT_FOUND, Html("<h1>Factura no encontrada</h1>")).into_response(),
        }
    };
    Html(recibo::generar_html_recibo(
        &factura,
        &state.config.nombre_comercial,
        &state.config.cai,
        &state.config.rango_autorizado,
        &state.config.fecha_limite_emision,
    ))
    .into_response()
}

async fn procesar_cola_http(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let state_cola = state.clone();
    let res = tokio::task::spawn_blocking(move || {
        let almacen = state_cola.almacen.lock().unwrap();
        cola::procesar_cola(&almacen, state_cola.sar.as_ref(), state_cola.firmador.as_ref())
    }).await;
    match res {
        Ok(Ok(r)) => Json(r).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e.to_string() }))).into_response(),
    }
}

async fn listar_cola_pendientes(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let almacen = state.almacen.lock().unwrap();
    match almacen.pendientes_envio() {
        Ok(items) => Json(items.into_iter().map(|i| serde_json::json!({
            "id_interno": i.id_interno,
            "fecha_emision": i.fecha_emision.to_rfc3339(),
            "intentos": i.intentos,
            "vence_24h": i.vence_24h.to_rfc3339(),
        })).collect::<Vec<_>>()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn contingencia_get(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    Json(serde_json::json!({
        "activo": state.contingencia.load(Ordering::SeqCst),
        "motivo": state.motivo_contingencia.lock().unwrap().clone(),
        "cai_contingencia": state.config.cai_contingencia,
        "rango_contingencia": state.config.rango_contingencia,
        "fecha_limite_contingencia": state.config.fecha_limite_contingencia,
    }))
}

async fn contingencia_post(State(state): State<Arc<AppState>>, Json(req): Json<ContingenciaRequest>) -> impl IntoResponse {
    state.contingencia.store(req.activo, Ordering::SeqCst);
    *state.motivo_contingencia.lock().unwrap() = if req.activo { req.motivo.clone() } else { None };
    Json(serde_json::json!({
        "activo": state.contingencia.load(Ordering::SeqCst),
        "motivo": state.motivo_contingencia.lock().unwrap().clone(),
        "cai_contingencia": state.config.cai_contingencia,
        "rango_contingencia": state.config.rango_contingencia,
        "fecha_limite_contingencia": state.config.fecha_limite_contingencia,
    }))
}

async fn contingencia_reporte_http(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let facturas = state.almacen.lock().unwrap().listar_facturas_contingencia().unwrap_or_default();
    if facturas.is_empty() {
        return Json(serde_json::json!({ "ok": true, "archivos": [] })).into_response();
    }
    let empresa = contingencia::DatosEmpresa {
        nombre_comercial: state.config.nombre_comercial.clone(),
        rtn_emisor: state.config.rtn_emisor.clone(),
        serie: state.config.serie.clone(),
        cai_contingencia: state.config.cai_contingencia.clone().unwrap_or_else(|| "PENDIENTE".to_string()),
        rango_contingencia: state.config.rango_contingencia.clone().unwrap_or_else(|| "PENDIENTE".to_string()),
        fecha_limite_contingencia: state.config.fecha_limite_contingencia.clone().unwrap_or_else(|| "PENDIENTE".to_string()),
    };
    let carpeta = resolver_rel_config("reportes_contingencia");
    match contingencia::generar_reporte(&empresa, &facturas, &carpeta) {
        Ok(archivos) => Json(serde_json::json!({ "ok": true, "archivos": archivos })).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn listar_productos_http(State(state): State<Arc<AppState>>, Query(q): Query<ProductosQuery>) -> impl IntoResponse {
    let solo_activos = matches!(q.activos.as_deref(), Some("1" | "true" | "yes"));
    match state.almacen.lock().unwrap().listar_productos(solo_activos) {
        Ok(ps) => Json(ps).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn crear_producto_http(State(state): State<Arc<AppState>>, Json(req): Json<ProductoRequest>) -> impl IntoResponse {
    let p = Producto {
        codigo: req.codigo.trim().to_string(),
        descripcion: req.descripcion.trim().to_string(),
        precio_unitario: req.precio_unitario,
        tasa_isv: req.tasa_isv.trim().to_string(),
        stock_actual: req.stock_actual,
        stock_minimo: req.stock_minimo,
        activo: req.activo,
    };
    match state.almacen.lock().unwrap().crear_o_actualizar_producto(&p) {
        Ok(_) => Json(serde_json::json!({ "ok": true, "producto": p })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn eliminar_producto_http(State(state): State<Arc<AppState>>, Path(codigo): Path<String>) -> impl IntoResponse {
    match state.almacen.lock().unwrap().eliminar_producto(&codigo) {
        Ok(_) => Json(serde_json::json!({ "ok": true })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

fn aplicar_movimiento(almacen: &AlmacenFiscal, tipo: &str, req: MovimientoRequest) -> Result<Vec<String>, String> {
    let motivo = req.motivo.as_deref().unwrap_or("Ajuste manual").trim();
    if motivo.is_empty() { return Err("Motivo no puede estar vacío".to_string()); }
    almacen.aplicar_movimiento_inventario(&req.codigo_producto, tipo, req.cantidad, motivo, req.referencia.as_deref(), None)
}

async fn inventario_entrada_http(State(state): State<Arc<AppState>>, Json(req): Json<MovimientoRequest>) -> impl IntoResponse {
    match aplicar_movimiento(&state.almacen.lock().unwrap(), "entrada", req) {
        Ok(w) => Json(serde_json::json!({ "ok": true, "warnings": w })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn inventario_salida_http(State(state): State<Arc<AppState>>, Json(req): Json<MovimientoRequest>) -> impl IntoResponse {
    match aplicar_movimiento(&state.almacen.lock().unwrap(), "salida", req) {
        Ok(w) => Json(serde_json::json!({ "ok": true, "warnings": w })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn inventario_ajuste_http(State(state): State<Arc<AppState>>, Json(req): Json<MovimientoRequest>) -> impl IntoResponse {
    match aplicar_movimiento(&state.almacen.lock().unwrap(), "ajuste", req) {
        Ok(w) => Json(serde_json::json!({ "ok": true, "warnings": w })).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn inventario_stock_http(State(state): State<Arc<AppState>>, Query(q): Query<StockQuery>) -> impl IntoResponse {
    let solo_bajo = matches!(q.bajo.as_deref(), Some("1" | "true" | "yes"));
    let almacen = state.almacen.lock().unwrap();
    let res = if solo_bajo { almacen.listar_productos_stock_bajo() } else { almacen.listar_productos(true) };
    match res {
        Ok(ps) => Json(ps).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

async fn inventario_movimientos_http(State(state): State<Arc<AppState>>, Query(q): Query<MovimientosQuery>) -> impl IntoResponse {
    let limite = q.limite.unwrap_or(200).min(2000);
    match state.almacen.lock().unwrap().listar_movimientos_inventario(q.codigo.as_deref(), limite) {
        Ok(ms) => Json(ms).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, Json(serde_json::json!({ "error": e }))).into_response(),
    }
}

const HTML_APP: &str = r##"<!doctype html>
<html lang="es" data-theme="dark">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Facturación Local HN — Recibos</title>
  <style>
    :root { --bg: #0f172a; --panel: #1e293b; --text: #f8fafc; --muted: #94a3b8; --border: #334155; --accent: #38bdf8; --warn: #f59e0b; --danger: #dc2626; --ok: #22c55e; }
    [data-theme="light"] { --bg: #f8fafc; --panel: #ffffff; --text: #0f172a; --muted: #475569; --border: #cbd5e1; --accent: #0284c7; --warn: #b45309; --danger: #dc2626; --ok: #16a34a; }
    * { box-sizing: border-box; }
    body { margin: 0; font-family: system-ui, sans-serif; background: var(--bg); color: var(--text); }
    header { display: flex; justify-content: space-between; align-items: center; padding: 12px 18px; border-bottom: 1px solid var(--border); background: var(--panel); gap: 10px; flex-wrap: wrap; }
    .badge { background: color-mix(in srgb, var(--warn) 18%, transparent); color: var(--warn); border: 1px solid var(--warn); padding: 4px 10px; border-radius: 999px; font-size: 12px; font-weight: 600; }
    main { display: grid; grid-template-columns: 1.15fr 0.85fr; gap: 16px; padding: 16px; max-width: 1440px; margin: 0 auto; }
    .card { background: var(--panel); border: 1px solid var(--border); border-radius: 10px; padding: 16px; margin-bottom: 16px; }
    h2 { margin: 0 0 12px; font-size: 16px; }
    h3 { margin: 12px 0 8px; font-size: 14px; color: var(--muted); }
    .row { display: flex; gap: 8px; flex-wrap: wrap; margin-bottom: 8px; align-items: center; }
    input, select, button { padding: 8px 10px; border-radius: 6px; border: 1px solid var(--border); background: var(--bg); color: var(--text); font-size: 13px; }
    button { cursor: pointer; font-weight: 600; }
    button.primary { background: var(--accent); color: #082f49; border: none; }
    button.danger { background: var(--danger); color: #fff; border: none; }
    table { width: 100%; border-collapse: collapse; font-size: 13px; }
    th, td { text-align: left; padding: 7px 6px; border-bottom: 1px solid var(--border); }
    tbody tr:hover { background: color-mix(in srgb, var(--accent) 8%, transparent); }
    .tag-cont { color: #f87171; font-weight: 700; margin-left: 4px; }
    .recibo { background: #fff; color: #0f172a; padding: 16px; border-radius: 8px; font-family: "Courier New", monospace; font-size: 12px; white-space: pre-wrap; border: 1px solid var(--border); }
    .totales-grid { display: grid; grid-template-columns: 1fr 1fr; gap: 6px 18px; font-size: 13px; margin-top: 8px; }
    .linea-item { display: flex; gap: 6px; flex-wrap: wrap; align-items: center; margin-bottom: 6px; }
    @media (max-width: 960px) { main { grid-template-columns: 1fr; } }
  </style>
</head>
<body>
  <header>
    <div class="row" style="margin:0;">
      <strong>Facturación Local HN</strong>
      <span class="badge">SIMULADO / PENDIENTE HOMOLOGACIÓN SAR</span>
      <span id="sesion_badge" class="badge">Sesión: verificando…</span>
    </div>
    <div class="row" style="margin:0;">
      <input id="login_user" placeholder="Usuario" style="width:105px" />
      <input id="login_pass" type="password" placeholder="Clave" style="width:105px" />
      <button class="primary" onclick="login()">Entrar</button>
      <button onclick="logout()">Salir</button>
      <button onclick="toggleTheme()">Tema Claro / Oscuro</button>
    </div>
  </header>

  <main>
    <section>
      <div class="card">
        <h2>Emitir factura</h2>
        <div class="row">
          <input id="f_rtn" placeholder="RTN emisor" style="width:155px" />
          <input id="f_serie" placeholder="Serie" style="width:120px" />
          <input id="f_rtn_cli" placeholder="RTN Cliente (opcional)" style="width:185px" />
        </div>
        <div class="row">
          <input id="f_cliente" value="Consumidor Final" placeholder="Nombre cliente" style="width:210px" />
        </div>
        <div class="row">
          <input id="f_dir_cli" placeholder="Dirección cliente (opcional)" style="width:170px" />
          <select id="f_pago">
            <option value="">Forma de pago…</option>
            <option value="Efectivo">Efectivo</option>
            <option value="Tarjeta">Tarjeta</option>
            <option value="Transferencia">Transferencia</option>
            <option value="Crédito">Crédito</option>
          </select>
          <input id="f_plazo" placeholder="Plazo (ej. Contado, 30 días)" style="width:175px" />
          <input id="f_cond" placeholder="Condiciones adicionales" style="flex:1;min-width:150px" />
        </div>
        <div id="lineas_container"></div>
        <div class="row" style="margin-top:8px;">
          <button onclick="agregarLinea()">+ Línea</button>
          <button class="primary" onclick="emitirFactura()">Emitir y preparar recibo</button>
        </div>
        <div class="totales-grid" id="preview_totales">
          <div>Exento 0%: L 0.00</div>
          <div>Subtotal: L 0.00</div>
          <div>Gravado 15%: L 0.00 (ISV: 0.00)</div>
          <div>Gravado 18%: L 0.00 (ISV: 0.00)</div>
          <div><strong>Total ISV: L 0.00</strong></div>
          <div><strong>Total: L 0.00</strong></div>
        </div>
      </div>

      <div class="card">
        <div class="row" style="justify-content:space-between;">
          <h2 style="margin:0;">Bandeja de facturas</h2>
          <div class="row" style="margin:0;">
            <button onclick="cargarTodo()">Actualizar</button>
          </div>
        </div>
        <table>
          <thead><tr><th>Doc</th><th>Cliente</th><th>Total</th><th>Estado</th><th>Acciones</th></tr></thead>
          <tbody id="tabla_facturas"></tbody>
        </table>
      </div>

      <div class="card">
        <h2>Productos (catálogo)</h2>
        <div class="row">
          <input id="p_cod" placeholder="Código (ej. SRV-01)" style="width:140px" />
          <input id="p_desc" placeholder="Descripción" style="flex:1;min-width:170px" />
          <input id="p_precio" type="number" step="0.01" placeholder="Precio" style="width:95px" />
          <select id="p_tasa">
            <option value="General">ISV 15%</option>
            <option value="Exento">Exento 0%</option>
            <option value="Selectivo">ISV 18%</option>
          </select>
          <input id="p_stock" type="number" step="0.01" value="0" style="width:75px" />
          <input id="p_min" type="number" step="0.01" value="0" style="width:75px" />
          <button class="primary" onclick="guardarProducto()">Guardar</button>
        </div>
        <table>
          <thead><tr><th>Código</th><th>Descripción</th><th>Precio</th><th>Tasa</th><th>Stock</th><th>Mín</th><th></th></tr></thead>
          <tbody id="tabla_productos"></tbody>
        </table>
      </div>

      <div class="card">
        <h2>Inventario</h2>
        <div class="row">
          <select id="inv_prod" style="flex:1;min-width:220px"></select>
          <select id="inv_tipo">
            <option value="entrada">Entrada</option>
            <option value="salida">Salida</option>
            <option value="ajuste">Ajuste</option>
          </select>
          <input id="inv_cant" type="number" step="0.01" placeholder="Cantidad" style="width:100px" />
        </div>
        <div class="row">
          <input id="inv_motivo" placeholder="Motivo (ej. Compra, Inventario físico)" style="flex:1;min-width:220px" />
          <button class="primary" onclick="aplicarMovimiento()">Aplicar movimiento</button>
        </div>
        <h3>Stock actual</h3>
        <table>
          <thead><tr><th>Código</th><th>Descripción</th><th>Stock</th><th>Mín</th><th>Estado</th></tr></thead>
          <tbody id="tabla_stock"></tbody>
        </table>
        <h3>Movimientos recientes</h3>
        <table>
          <thead><tr><th>Fecha</th><th>Código</th><th>Tipo</th><th>Cantidad</th><th>Motivo</th></tr></thead>
          <tbody id="tabla_movs"></tbody>
        </table>
      </div>

      <div class="card">
        <h2>Contingencia</h2>
        <label class="row" style="cursor:pointer;">
          <input id="cont_activo" type="checkbox" />
          <span>Modo contingencia activo</span>
        </label>
        <div class="row">
          <input id="cont_motivo" placeholder="Motivo (ej. Falla internet)" style="flex:1;min-width:220px" />
          <button class="primary" onclick="guardarContingencia()">Aplicar</button>
          <button onclick="reporteContingencia()">Reporte</button>
        </div>
        <pre id="cont_json" style="margin:0;font-size:12px;overflow:auto;"></pre>
      </div>

      <div class="card">
        <h2>Cola SAR</h2>
        <div class="row">
          <button onclick="procesarCola()">Procesar cola pendiente</button>
          <button onclick="verPendientes()">Ver pendientes</button>
        </div>
        <pre id="cola_out" style="margin:0;font-size:12px;overflow:auto;">Sin consultar.</pre>
      </div>

      <div class="card" id="card_usuarios" style="display:none;">
        <h2>Usuarios (admin)</h2>
        <div class="row">
          <input id="usr_name" placeholder="username" />
          <input id="usr_pass" type="password" placeholder="password" />
          <select id="usr_rol">
            <option value="cajero">cajero</option>
            <option value="contador">contador</option>
            <option value="auditor">auditor</option>
            <option value="admin">admin</option>
          </select>
          <button class="primary" onclick="crearUsuario()">Crear</button>
        </div>
        <pre id="usuarios_out" style="margin:0;font-size:12px;overflow:auto;"></pre>
      </div>
    </section>

    <section>
      <div class="card">
        <div class="row" style="justify-content:space-between;">
          <h2 style="margin:0;">Recibo físico</h2>
          <div class="row" style="margin:0;">
            <button class="primary" onclick="imprimirSeleccionada()">Imprimir 80mm (ESC/POS)</button>
            <button class="primary" onclick="abrirReciboHtml()">Imprimir HTML</button>
          </div>
        </div>
        <div id="recibo" class="recibo" style="margin-top:10px;">========================================
  SIMULADO / PENDIENTE HOMOLOGACIÓN SAR
========================================
CAI: [PENDIENTE] | Rango: [PENDIENTE] | Límite: [PENDIENTE]
Selecciona o emite una factura para previsualizar el comprobante.</div>
      </div>

      <div class="card">
        <h2>Bitácora de factura</h2>
        <pre id="bitacora" style="margin:0;font-size:12px;overflow:auto;">Sin selección.</pre>
      </div>
    </section>
  </main>

  <script>
    let facturasCache = [];
    let productosCache = [];
    let seleccionadaId = null;

    function toggleTheme() {
      const html = document.documentElement;
      html.dataset.theme = html.dataset.theme === "dark" ? "light" : "dark";
    }

    function opcionesProductosHtml() {
      return `<option value="">-- Producto del catálogo --</option>` + productosCache.map(p =>
        `<option value="${p.codigo}">${p.codigo} — ${p.descripcion}</option>`
      ).join("");
    }

    function agregarLinea(def = {}) {
      const cont = document.getElementById("lineas_container");
      const div = document.createElement("div");
      div.className = "linea-item";
      div.innerHTML = `
        <select class="l_prod" onchange="aplicarProductoLinea(this)" style="min-width:190px">${opcionesProductosHtml()}</select>
        <input class="l_cod" placeholder="Código" value="${def.cod || ""}" style="width:90px" oninput="recalcularPreview()" />
        <input class="l_desc" placeholder="Descripción" value="${def.desc || "Servicio técnico"}" style="flex:1;min-width:140px" oninput="recalcularPreview()" />
        <input class="l_cant" type="number" step="0.01" value="${def.cant ?? 1}" style="width:70px" oninput="recalcularPreview()" />
        <input class="l_precio" type="number" step="0.01" value="${def.precio ?? 500}" style="width:90px" oninput="recalcularPreview()" />
        <select class="l_isv" onchange="recalcularPreview()">
          <option value="General" ${(def.isv || "General") === "General" ? "selected" : ""}>ISV 15%</option>
          <option value="Exento" ${def.isv === "Exento" ? "selected" : ""}>Exento 0%</option>
          <option value="Selectivo" ${def.isv === "Selectivo" ? "selected" : ""}>ISV 18%</option>
        </select>
      `;
      cont.appendChild(div);
      recalcularPreview();
    }

    function aplicarProductoLinea(sel) {
      const p = productosCache.find(x => x.codigo === sel.value);
      if (!p) return;
      const row = sel.closest(".linea-item");
      row.querySelector(".l_cod").value = p.codigo;
      row.querySelector(".l_desc").value = p.descripcion;
      row.querySelector(".l_precio").value = p.precio_unitario;
      row.querySelector(".l_isv").value = p.tasa_isv || "General";
      recalcularPreview();
    }

    function leerLineas() {
      return [...document.querySelectorAll(".linea-item")].map(row => ({
        codigo_producto: row.querySelector(".l_cod").value.trim() || "SRV-01",
        descripcion: row.querySelector(".l_desc").value.trim() || "Servicio",
        cantidad: Number(row.querySelector(".l_cant").value || 0),
        precio_unitario: Number(row.querySelector(".l_precio").value || 0),
        tasa_isv: row.querySelector(".l_isv").value
      }));
    }

    function recalcularPreview() {
      let ex0 = 0, g15 = 0, i15 = 0, g18 = 0, i18 = 0;
      for (const l of leerLineas()) {
        const sub = l.cantidad * l.precio_unitario;
        if (l.tasa_isv === "Exento") ex0 += sub;
        else if (l.tasa_isv === "Selectivo") { g18 += sub; i18 += sub * 0.18; }
        else { g15 += sub; i15 += sub * 0.15; }
      }
      const subTotal = ex0 + g15 + g18;
      const isvTotal = i15 + i18;
      const total = subTotal + isvTotal;
      document.getElementById("preview_totales").innerHTML = `
        <div>Exento 0%: L ${ex0.toFixed(2)}</div>
        <div>Subtotal: L ${subTotal.toFixed(2)}</div>
        <div>Gravado 15%: L ${g15.toFixed(2)} (ISV: ${i15.toFixed(2)})</div>
        <div>Gravado 18%: L ${g18.toFixed(2)} (ISV: ${i18.toFixed(2)})</div>
        <div><strong>Total ISV: L ${isvTotal.toFixed(2)}</strong></div>
        <div><strong>Total: L ${total.toFixed(2)}</strong></div>
      `;
    }

    async function cargarConfig() {
      const res = await fetch("/api/config");
      if (!res.ok) return;
      const cfg = await res.json();
      if (!document.getElementById("f_rtn").value) document.getElementById("f_rtn").value = cfg.rtn_emisor || "";
      if (!document.getElementById("f_serie").value) document.getElementById("f_serie").value = cfg.serie || "";
    }

    async function cargarSesion() {
      const res = await fetch("/api/sesion");
      if (!res.ok) return;
      const s = await res.json();
      const b = document.getElementById("sesion_badge");
      if (s.autenticado) {
        b.textContent = `${s.username} (${s.rol})`;
        const showAdmin = s.rol === "admin";
        document.getElementById("card_usuarios").style.display = showAdmin ? "block" : "none";
        if (showAdmin) cargarUsuarios();
      } else {
        b.textContent = "Sin sesión";
        document.getElementById("card_usuarios").style.display = "none";
      }
    }

    async function login() {
      const username = document.getElementById("login_user").value.trim();
      const password = document.getElementById("login_pass").value;
      const res = await fetch("/api/login", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ username, password })
      });
      const data = await res.json();
      if (!res.ok) return alert(data.error || "Login fallido");
      await cargarTodo();
    }

    async function logout() {
      await fetch("/api/logout", { method: "POST" });
      await cargarSesion();
    }

    async function cargarUsuarios() {
      const res = await fetch("/api/usuarios");
      if (!res.ok) return;
      document.getElementById("usuarios_out").textContent = JSON.stringify(await res.json(), null, 2);
    }

    async function crearUsuario() {
      const username = document.getElementById("usr_name").value.trim();
      const password = document.getElementById("usr_pass").value;
      const rol = document.getElementById("usr_rol").value;
      const res = await fetch("/api/usuarios", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ username, password, rol })
      });
      const data = await res.json();
      if (!res.ok) return alert(data.error || "Error creando usuario");
      document.getElementById("usr_name").value = "";
      document.getElementById("usr_pass").value = "";
      await cargarUsuarios();
    }

    function renderRecibo(reg) {
      if (!reg) return;
      const f = reg.factura;
      const lineas = (f.lineas || []).map(l =>
        `${l.codigo_producto || ""} ${l.descripcion}  ${l.cantidad} x L ${Number(l.precio_unitario).toFixed(2)}`
      ).join("\n");
      document.getElementById("recibo").textContent =
`========================================
  SIMULADO / PENDIENTE HOMOLOGACIÓN SAR
========================================
${f.nombre_emisor || "EMPRESA"} | RTN: ${f.rtn_emisor}
CAI: ${f.cai_emisor || "[PENDIENTE]"} | Rango: ${f.rango_autorizado || "[PENDIENTE]"}
Límite: ${f.fecha_limite_emision || "[PENDIENTE]"}
DOC: ${f.serie}-${f.correlativo}${f.tipo_dte === "02" ? " [CONT]" : ""} | Estado: ${f.estado_sar}
Cliente: ${f.nombre_cliente} (${f.rtn_cliente || "CF"})
----------------------------------------
${lineas}
----------------------------------------
Subtotal: L ${Number(reg.subtotal).toFixed(2)}
ISV:      L ${Number(reg.isv_total).toFixed(2)}
Total:    L ${Number(reg.total).toFixed(2)}
Son: ${reg.total_letras}
CAEE: ${f.caee || "PENDIENTE"}`;
      const evs = reg.bitacora || [];
      document.getElementById("bitacora").textContent = evs.length
        ? evs.map(e => `[${e.timestamp}] ${e.tipo}: ${e.detalle}`).join("\n")
        : "Sin eventos registrados.";
    }

    function seleccionarFactura(id) {
      seleccionadaId = id;
      const reg = facturasCache.find(x => x.factura.id_interno === id);
      if (reg) renderRecibo(reg);
    }

    async function cargarFacturas() {
      const res = await fetch("/api/facturas");
      if (!res.ok) return;
      facturasCache = await res.json();
      document.getElementById("tabla_facturas").innerHTML = facturasCache.map(r => {
        const f = r.factura;
        const contTag = f.tipo_dte === "02" ? `<span class="tag-cont">[CONT]</span>` : "";
        return `
          <tr>
            <td>${f.serie}-${f.correlativo}${contTag}</td>
            <td>${f.nombre_cliente}</td>
            <td>L ${Number(r.total).toFixed(2)}</td>
            <td>${f.estado_sar}</td>
            <td>
              <button onclick="seleccionarFactura('${f.id_interno}')">Ver</button>
              <button class="danger" onclick="anularFactura('${f.id_interno}')">Anular</button>
            </td>
          </tr>
        `;
      }).join("");
      if (!seleccionadaId && facturasCache.length) seleccionarFactura(facturasCache[0].factura.id_interno);
    }

    async function emitirFactura() {
      const payload = {
        rtn_emisor: document.getElementById("f_rtn").value.trim(),
        serie: document.getElementById("f_serie").value.trim(),
        rtn_cliente: document.getElementById("f_rtn_cli").value.trim() || null,
        nombre_cliente: document.getElementById("f_cliente").value.trim() || "Consumidor Final",
        direccion_cliente: document.getElementById("f_dir_cli").value.trim() || null,
        forma_pago: document.getElementById("f_pago").value || null,
        plazo_pago: document.getElementById("f_plazo").value.trim() || null,
        condiciones: document.getElementById("f_cond").value.trim() || null,
        lineas: leerLineas()
      };
      const res = await fetch("/api/facturas", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload)
      });
      const data = await res.json();
      if (!res.ok) return alert(data.error || "Error emitiendo factura");
      seleccionadaId = data.factura.id_interno;
      await cargarFacturas();
      renderRecibo(data);
      await cargarProductosYInventario();
    }

    async function anularFactura(id) {
      const motivo = prompt("Motivo de anulación:");
      if (!motivo) return;
      const res = await fetch(`/api/facturas/${id}/anular`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ motivo })
      });
      const data = await res.json();
      if (!res.ok) return alert(data.error || "Error anulando");
      await cargarFacturas();
      if (seleccionadaId === id) renderRecibo(data);
    }

    async function imprimirSeleccionada() {
      if (!seleccionadaId) return alert("Selecciona una factura.");
      const res = await fetch(`/api/facturas/${seleccionadaId}/imprimir`, { method: "POST" });
      const data = await res.json();
      if (!res.ok) return alert(data.error || "Error imprimiendo");
      alert("Impreso en: " + data.destino);
    }

    function abrirReciboHtml() {
      if (!seleccionadaId) return alert("Selecciona una factura.");
      window.open(`/api/facturas/${seleccionadaId}/recibo-html`, "_blank");
    }

    async function procesarCola() {
      const res = await fetch("/api/cola/procesar", { method: "POST" });
      const txt = JSON.stringify(await res.json(), null, 2);
      document.getElementById("cola_out").textContent = txt;
      await cargarFacturas();
    }

    async function verPendientes() {
      const res = await fetch("/api/cola/pendientes");
      document.getElementById("cola_out").textContent = JSON.stringify(await res.json(), null, 2);
    }

    async function cargarProductosYInventario() {
      const resP = await fetch("/api/productos");
      if (resP.ok) {
        productosCache = await resP.json();
        document.getElementById("tabla_productos").innerHTML = productosCache.map(p => `
          <tr>
            <td>${p.codigo}</td>
            <td>${p.descripcion}</td>
            <td>L ${Number(p.precio_unitario).toFixed(2)}</td>
            <td>${p.tasa_isv}</td>
            <td>${p.stock_actual}</td>
            <td>${p.stock_minimo}</td>
            <td><button class="danger" onclick="eliminarProducto('${p.codigo}')">Eliminar</button></td>
          </tr>
        `).join("");
        const opts = opcionesProductosHtml();
        document.getElementById("inv_prod").innerHTML = opts;
        document.querySelectorAll(".l_prod").forEach(sel => {
          const prev = sel.value;
          sel.innerHTML = opts;
          sel.value = prev;
        });
      }
      const resS = await fetch("/api/inventario/stock");
      if (resS.ok) {
        const stock = await resS.json();
        document.getElementById("tabla_stock").innerHTML = stock.map(p => `
          <tr>
            <td>${p.codigo}</td><td>${p.descripcion}</td><td>${p.stock_actual}</td><td>${p.stock_minimo}</td>
            <td>${Number(p.stock_actual) <= Number(p.stock_minimo) ? "BAJO" : "OK"}</td>
          </tr>
        `).join("");
      }
      const resM = await fetch("/api/inventario/movimientos?limite=20");
      if (resM.ok) {
        const movs = await resM.json();
        document.getElementById("tabla_movs").innerHTML = movs.map(m => `
          <tr><td>${m.creado_en || ""}</td><td>${m.codigo_producto}</td><td>${m.tipo}</td><td>${m.cantidad}</td><td>${m.motivo}</td></tr>
        `).join("");
      }
    }

    async function guardarProducto() {
      const payload = {
        codigo: document.getElementById("p_cod").value.trim(),
        descripcion: document.getElementById("p_desc").value.trim(),
        precio_unitario: Number(document.getElementById("p_precio").value || 0),
        tasa_isv: document.getElementById("p_tasa").value,
        stock_actual: Number(document.getElementById("p_stock").value || 0),
        stock_minimo: Number(document.getElementById("p_min").value || 0),
        activo: true
      };
      const res = await fetch("/api/productos", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload)
      });
      const data = await res.json();
      if (!res.ok) return alert(data.error || "Error guardando producto");
      await cargarProductosYInventario();
    }

    async function eliminarProducto(codigo) {
      const res = await fetch(`/api/productos/${encodeURIComponent(codigo)}`, { method: "DELETE" });
      if (!res.ok) return alert("Error eliminando producto");
      await cargarProductosYInventario();
    }

    async function aplicarMovimiento() {
      const tipo = document.getElementById("inv_tipo").value;
      const payload = {
        codigo_producto: document.getElementById("inv_prod").value,
        cantidad: Number(document.getElementById("inv_cant").value || 0),
        motivo: document.getElementById("inv_motivo").value.trim()
      };
      const res = await fetch(`/api/inventario/${tipo}`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload)
      });
      const data = await res.json();
      if (!res.ok) return alert(data.error || "Error en movimiento");
      await cargarProductosYInventario();
    }

    async function cargarContingencia() {
      const res = await fetch("/api/contingencia");
      if (!res.ok) return;
      const c = await res.json();
      document.getElementById("cont_activo").checked = Boolean(c.activo);
      document.getElementById("cont_motivo").value = c.motivo || "";
      document.getElementById("cont_json").textContent = JSON.stringify(c, null, 2);
    }

    async function guardarContingencia() {
      const res = await fetch("/api/contingencia", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          activo: document.getElementById("cont_activo").checked,
          motivo: document.getElementById("cont_motivo").value.trim() || null
        })
      });
      if (!res.ok) return alert("Error actualizando contingencia");
      document.getElementById("cont_json").textContent = JSON.stringify(await res.json(), null, 2);
    }

    async function reporteContingencia() {
      const res = await fetch("/api/contingencia/reporte", { method: "POST" });
      alert(JSON.stringify(await res.json(), null, 2));
    }

    async function cargarTodo() {
      await cargarSesion();
      await cargarConfig();
      await cargarFacturas();
      await cargarProductosYInventario();
      await cargarContingencia();
    }

    agregarLinea();
    cargarTodo();
  </script>
</body>
</html>
"##;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valor_flag_encuentra_valor() {
        let args: Vec<String> = vec![
            "web_ui".to_string(),
            "--rtn".to_string(),
            "08019999123456".to_string(),
        ];
        assert_eq!(valor_flag(&args, "--rtn"), Some("08019999123456"));
        assert_eq!(valor_flag(&args, "--no-existe"), None);
    }

    #[test]
    fn valor_flag_no_toma_siguiente_flag_como_valor() {
        let args: Vec<String> = vec![
            "web_ui".to_string(),
            "--generar-llaves".to_string(),
            "--rtn".to_string(),
        ];
        assert_eq!(valor_flag(&args, "--generar-llaves"), None);
    }

    #[test]
    fn modo_sar_default_es_simulado() {
        let cfg = ConfigCliente::default();
        let m = modo_sar_de_config(&cfg).unwrap();
        assert_eq!(m, ModoSar::Simulado);
    }

    #[test]
    fn construir_clientes_simulado_ok() {
        let cfg = ConfigCliente::default();
        let (_sar, _firmador) = construir_clientes(&cfg).unwrap();
    }

    #[test]
    fn construir_clientes_homologacion_requiere_url() {
        let mut cfg = ConfigCliente::default();
        cfg.modo_sar = Some("homologacion".to_string());
        let r = construir_clientes(&cfg);
        assert!(r.is_err());
        assert!(r.err().unwrap().contains("sar_base_url"));
        cfg.sar_base_url = Some("https://homolog.sar.local".to_string());
        let r2 = construir_clientes(&cfg);
        assert!(r2.is_err());
        cfg.firmador_llave_path = Some("no_existe.pem".to_string());
        let r3 = construir_clientes(&cfg);
        assert!(r3.is_err());
    }

    #[test]
    fn parsear_fecha_inicio_y_fin() {
        assert!(parsear_fecha_inicio("2026-01-01").is_some());
        assert!(parsear_fecha_inicio("basura").is_none());
        assert!(parsear_fecha_fin("2026-12-31").is_some());
        assert!(parsear_fecha_fin("2026-13-01").is_none());
    }
}
