//! Administration commands, run with the database owner's connection
//! (ADMIN_DATABASE_URL):
//!
//!   server migrate
//!     Applies every migration and sets the service role passwords from
//!     GATEWAY_DB_PASSWORD, ENGINE_DB_PASSWORD and SERVER_DB_PASSWORD.
//!
//!   server create-admin EMAIL NAME
//!     Creates the first administrator, reading the password from standard
//!     input. Refused once an administrator exists.
//!
//!   server serve
//!     Runs the HTTP API with the server's own role. Reads SERVER_DATABASE_URL,
//!     SERVER_PUBLIC_ORIGIN (where the workspace page is served, for example
//!     https://agents.example.com) and SERVER_BIND (default 127.0.0.1:8090).
//!     SERVER_TRUSTED_PROXIES lists the reverse proxy IPs whose
//!     X-Forwarded-For is believed for sign-in rate limits (default: none).
//!     GATEWAY_ADMIN_SECRET and SERVER_GATEWAY_URL (default
//!     http://127.0.0.1:8081) enable the key, limit and usage routes. Refuses
//!     to start with the gateway issuer secret, the master key, provider keys
//!     or the Telegram bot token.
//!
//!   server telegram
//!     Runs the Telegram bot, the only process that holds TELEGRAM_BOT_TOKEN.
//!     Reads SERVER_DATABASE_URL, SERVER_PUBLIC_ORIGIN (for links in messages)
//!     and TELEGRAM_API_URL (default https://api.telegram.org). Refuses the
//!     same secrets as `serve`, and GATEWAY_ADMIN_SECRET.

use std::{io::BufRead, net::SocketAddr, process::ExitCode, time::Duration};

use secrecy::{ExposeSecret, SecretString};
use sqlx::{PgPool, postgres::PgPoolOptions};
use zeroize::Zeroize;

const USAGE: &str = "usage:\n  server migrate\n  server create-admin EMAIL NAME   (password on standard input)\n  server serve\n  server telegram";

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.as_slice() {
        [command] if command == "migrate" => migrate().await,
        [command] if command == "serve" => serve().await,
        [command] if command == "telegram" => telegram().await,
        [command, email, name] if command == "create-admin" => create_admin(email, name).await,
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(64);
        }
    };
    match result {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn connect() -> Result<PgPool, String> {
    let url = SecretString::from(
        std::env::var("ADMIN_DATABASE_URL").map_err(|_| "ADMIN_DATABASE_URL is not set")?,
    );
    PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(5))
        .connect(url.expose_secret())
        .await
        .map_err(|error| format!("could not connect: {error}"))
}

async fn migrate() -> Result<String, String> {
    let mut passwords = Vec::new();
    for (role, variable) in [
        ("ao_gateway", "GATEWAY_DB_PASSWORD"),
        ("ao_engine", "ENGINE_DB_PASSWORD"),
        ("ao_server", "SERVER_DB_PASSWORD"),
    ] {
        let value = std::env::var(variable).map_err(|_| format!("{variable} is not set"))?;
        if !server::valid_password(&value) {
            return Err(format!("{variable}: {}", server::PASSWORD_RULE));
        }
        passwords.push((role, SecretString::from(value)));
    }
    let pool = connect().await?;
    server::migrate_all(&pool)
        .await
        .map_err(|error| format!("migrate failed: {error}"))?;
    for (role, password) in &passwords {
        server::set_role_password(&pool, role, password).await?;
    }
    Ok("migrations applied; service role passwords set".to_string())
}

async fn create_admin(email: &str, name: &str) -> Result<String, String> {
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|_| "could not read the password from standard input")?;
    let password = SecretString::from(line.trim_end_matches(['\r', '\n']).to_string());
    line.zeroize();
    let pool = connect().await?;
    let id = server::accounts::bootstrap_admin(&pool, email, name, &password)
        .await
        .map_err(|error| format!("create-admin failed: {error}"))?;
    Ok(format!("administrator created (user id {id})"))
}

async fn serve() -> Result<String, String> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let url = SecretString::from(
        std::env::var("SERVER_DATABASE_URL").map_err(|_| "SERVER_DATABASE_URL is not set")?,
    );
    let origin =
        std::env::var("SERVER_PUBLIC_ORIGIN").map_err(|_| "SERVER_PUBLIC_ORIGIN is not set")?;
    let bind = std::env::var("SERVER_BIND").unwrap_or_else(|_| "127.0.0.1:8090".to_string());
    let problems = server::gateway_admin::unsafe_server_env(
        std::env::vars_os().map(|(name, _)| name.to_string_lossy().into_owned()),
    );
    if !problems.is_empty() {
        return Err(format!("unsafe environment: {}", problems.join("; ")));
    }
    let gateway = match std::env::var("GATEWAY_ADMIN_SECRET") {
        Ok(secret) => {
            let url = std::env::var("SERVER_GATEWAY_URL")
                .unwrap_or_else(|_| "http://127.0.0.1:8081".to_string());
            Some(server::gateway_admin::GatewayAdmin::new(
                &url,
                SecretString::from(secret),
            )?)
        }
        Err(_) => {
            tracing::warn!(
                "GATEWAY_ADMIN_SECRET is not set: key, limit and usage routes are disabled"
            );
            None
        }
    };
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(5))
        .connect(url.expose_secret())
        .await
        .map_err(|error| format!("could not connect: {error}"))?;
    let mut state = server::http::AppState::new(pool, &origin)?;
    if let Ok(list) = std::env::var("SERVER_TRUSTED_PROXIES") {
        state = state.with_trusted_proxies(server::http::parse_trusted_proxies(&list)?);
    }
    if let Some(gateway) = gateway {
        state = state.with_gateway(gateway);
    }
    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .map_err(|error| format!("could not listen on {bind}: {error}"))?;
    tracing::info!(bind = %bind, origin = %origin, "server listening");
    axum::serve(
        listener,
        server::http::router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await
    .map_err(|error| format!("server failed: {error}"))?;
    Ok("server stopped".to_string())
}

/// The Telegram bot: one loop reads people's messages (long polling), another
/// tells chats what happened to their tasks. Both go on after errors, with a
/// pause, and stop on SIGTERM or Ctrl-C.
async fn telegram() -> Result<String, String> {
    tracing_subscriber::fmt()
        .json()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
    let names: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    let mut problems: Vec<String> = server::gateway_admin::unsafe_server_env(
        names
            .iter()
            .filter(|name| !name.eq_ignore_ascii_case("TELEGRAM_BOT_TOKEN"))
            .cloned(),
    );
    if names.iter().any(|name| name == "GATEWAY_ADMIN_SECRET") {
        problems.push("GATEWAY_ADMIN_SECRET: the Telegram bot must not hold this".to_string());
    }
    if !problems.is_empty() {
        return Err(format!("unsafe environment: {}", problems.join("; ")));
    }
    let url = SecretString::from(
        std::env::var("SERVER_DATABASE_URL").map_err(|_| "SERVER_DATABASE_URL is not set")?,
    );
    let origin =
        std::env::var("SERVER_PUBLIC_ORIGIN").map_err(|_| "SERVER_PUBLIC_ORIGIN is not set")?;
    let token = SecretString::from(
        std::env::var("TELEGRAM_BOT_TOKEN").map_err(|_| "TELEGRAM_BOT_TOKEN is not set")?,
    );
    let api_url = std::env::var("TELEGRAM_API_URL")
        .unwrap_or_else(|_| "https://api.telegram.org".to_string());
    let api = std::sync::Arc::new(server::telegram::BotApi::new(&api_url, token)?);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .acquire_timeout(Duration::from_secs(5))
        .connect(url.expose_secret())
        .await
        .map_err(|error| format!("could not connect: {error}"))?;
    let bot = std::sync::Arc::new(server::telegram::Bot::new(pool, &origin));

    let username = api.username().await?;
    bot.save_username(&username)
        .await
        .map_err(|_| "could not save the bot name")?;
    tracing::info!(bot = %username, "telegram bot started");

    let notifier = {
        let (api, bot) = (std::sync::Arc::clone(&api), std::sync::Arc::clone(&bot));
        tokio::spawn(async move {
            loop {
                if let Err(error) = bot.notify(&api).await {
                    tracing::warn!(error = %error, "could not send task news");
                    tokio::time::sleep(Duration::from_secs(10)).await;
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        })
    };
    let reader = tokio::spawn(async move {
        loop {
            let offset = match bot.offset().await {
                Ok(offset) => offset,
                Err(_) => {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            let updates = match api.updates(offset).await {
                Ok(updates) => updates,
                Err(error) => {
                    tracing::warn!(error = %error, "could not read messages");
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            for update in updates {
                // Saved first: a message that breaks the bot is not read again
                // forever.
                if bot.save_offset(update.update_id + 1).await.is_err() {
                    break;
                }
                let Some(message) = update.message else {
                    continue;
                };
                if let Some(answer) = bot.handle(&message).await {
                    for piece in server::telegram::chunks(&answer) {
                        if let Err(error) = api.send(message.chat.id, &piece).await {
                            tracing::warn!(error = %error, "could not answer a message");
                        }
                    }
                }
            }
        }
    });
    shutdown().await;
    notifier.abort();
    reader.abort();
    Ok("telegram bot stopped".to_string())
}

async fn shutdown() {
    let terminate = async {
        if let Ok(mut signal) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            signal.recv().await;
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = terminate => {}
    }
}
