//! `retroweb` — Self-hostable 1990s retro HTTP/FTP proxy (`:8080`), Browservice live viewport (`:88`),
//! SMTP / POP3 / IMAP4rev1 mail servers + authentic 1998 Webmail (`hotmail.com`, `aol.com`, `prodigy.net`, `mindspring.com`),
//! 6 classic emulated startpages (`msn.com`, `yahoo.com`, `google.com`, `prodigy.com`, `aol.com`, `mindspring.com`),
//! configurable pipeline (`local_cache -> real_protoweb -> archive_org -> browservice -> raw_live`),
//! Dynamic Legacy Website Simulation Framework, and built-in multi-source RSS/Atom/JSON news wire.
//!
//! Compiles as both a native Rust binary and a single-file polyglot Cosmopolitan APE
//! (`bin/retroweb.com`) running unmodified on Linux, macOS, and Windows across `x86_64` & `arm64`.

// Work around the pinned Cosmopolitan 4.0.2 ARM64 sigsetjmp register/mask
// overlap. This is needed before main (OpenSSL CPU feature detection).
#[cfg(all(feature = "ape", target_arch = "aarch64", rust_ape_shim))]
core::arch::global_asm!(include_str!("ape_aarch64_sigsetjmp.S"));

mod xfire_auth;
mod xfire_server;
mod xfire_local;
mod xfire_rooms;
mod xfire_store;
mod xfire_wire;
mod aim_auth;
mod aim_chat;
mod aim_identity;
mod aim_wire;
mod aim_server;
mod aim_sync;
mod ape_net;
mod bbs;
mod browservice;
mod browservice_ppp_delta;
mod bots;
mod character_cards;
mod client_era;
mod client_geo;
mod domain_map;
mod config;
mod docker_sites;
mod download_headers;
mod dynamic_sites;
mod dynamic_script;
mod html_retro;
mod http_wire;
mod img_retro;
mod local_sites;
mod ftp_live;
mod ftp_ppp;
mod mail_server;
mod messenger;
mod messenger_update;
mod msn_avatar;
#[cfg(test)]
mod messenger_network_tests;
#[cfg(feature = "ssl40")]
mod ssl40;
mod mitm;
pub mod modem;
mod modem_runtime;
mod modem_inbound;
mod modem_link;
mod modem_online;
mod modem_console_encoding;
#[cfg(unix)]
mod modem_unix_console;
#[cfg(all(feature = "ape", target_os = "linux"))]
mod modem_windows_console;
mod modem_telnet;
mod modem_sound;
#[cfg(all(feature = "ape", target_os = "linux"))]
mod modem_peer_speed;
#[cfg(all(feature = "ape", target_os = "linux"))]
mod modem_windows;
mod protoweb_upstream;
mod protoweb_sessions;
mod proxy;
mod raw_cache;
mod cache_dedup;
mod cache_writes;
mod search_index;
mod noproto_index;
mod status_details;
mod rss_feeds;
mod news_images;
mod startpages;
mod dial_plan;
mod modem_dsp;
mod modem_native;
mod modem_dsp_runtime;
mod modem_sip;
mod modem_multilink;
mod modem_secret;
mod sip_line;
mod runtime_bundle;
mod sip;
mod throttle;
mod wayback;
mod web_ui;
mod webmail;
mod win_parent;

use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use tokio::net::TcpListener;
use tracing::{info, warn};

use crate::ape_net::{
    current_program_path, host_os_label, http_client_builder, normalize_host_path,
};
use crate::config::{sanitize_era, AppState, Config, RoutingMode, EMBEDDED_EXAMPLE_CONFIG};
use crate::local_sites::{list_local_sites, seed_default_sites_if_missing};
use crate::mail_server::spawn_mail_servers;
use crate::proxy::{handle_client_connection, handle_transparent_client_connection};
use crate::rss_feeds::{refresh_all_feeds, spawn_background_rss_poller};
use crate::throttle::ModemProfile;
use crate::wayback::{import_domain_from_wayback, summarize_cache};

#[derive(Parser, Debug)]
#[command(
    name = "retroweb",
    version,
    about = "Self-hostable 1990s HTTP/FTP proxy (:8080), Browservice (:88), SMTP/POP3/IMAP mail, startpages & Wayback studio"
)]
struct Cli {
    /// Path to configuration TOML file
    #[arg(
        short,
        long,
        global = true,
        default_value = "config.toml",
        env = "RETROWEB_CONFIG"
    )]
    config: String,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Start the HTTP/FTP forward proxy + Mail Servers + RetroWeb Studio (default)
    Run {
        /// Override listen address (default 0.0.0.0:8080)
        #[arg(short, long, env = "RETROWEB_LISTEN")]
        listen: Option<String>,

        /// Override target historical era (e.g. 1996, 1998, 1999)
        #[arg(long, env = "RETROWEB_ERA")]
        era: Option<String>,

        /// Override dial-up modem speed (unlimited, isdn_128k, v90_56k, v34_33k, v34_28k, v32_14k, bell_9600)
        #[arg(long, env = "RETROWEB_MODEM")]
        modem: Option<String>,

        /// Override default routing mode (hybrid, local_wayback, local_only, live_raw)
        #[arg(long, env = "RETROWEB_MODE")]
        mode: Option<String>,
    },
    /// Write default `config.toml` and seed starter retro sites in `data/`
    Init {
        /// Overwrite existing config.toml if present
        #[arg(long)]
        force: bool,
    },
    /// Set an AIM-only password for an existing email account (read password from standard input).
    AimEnroll { email: String },
    /// Set an Xfire-only password for an existing email account (read password from standard input).
    XfireEnroll { email: String },
    /// Create a standalone Xfire account that needs no mail account at all (read password from standard input).
    XfireLocalAdd {
        /// Xfire login name (1-32 ASCII alphanumerics, '-' or '_')
        name: String,
    },
    /// Delete a standalone Xfire account created with `xfire-local-add`.
    XfireLocalRemove {
        /// Xfire login name of the standalone account to delete
        name: String,
    },
    /// List the stable AIM screen names of existing accounts and bots.
    AimNames,
    /// Crawl all configured RSS/Atom/JSON news feeds once and print article counts
    Feeds,
    /// Import a historical website snapshot from the Wayback Machine into `data/sites/<domain>/`
    Import {
        /// Domain to archive (e.g. www.spacejam.com)
        domain: String,
        /// Target year or timestamp prefix
        #[arg(long, default_value = "1998")]
        era: String,
        /// Maximum number of pages/assets to pull via CDX discovery
        #[arg(long, default_value_t = 15)]
        max_pages: usize,
    },
    /// Display emulated startpages, pipeline order, mail accounts, Browservice runtime & cache stats
    Status,
    /// Compact existing HTTP cache bodies (run with the server stopped).
    DedupCache,
    /// Open the host audio output the modem speaker uses and play a test tone
    SpeakerTest,
}

fn main() -> Result<()> {
    server_main()
}

#[tokio::main]
async fn server_main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    // Before the port binding: one instance owns the sound device, and this
    // probe has to be runnable while the real server is stopped.
    if std::env::var_os("RETROWEB_SPEAKER_TEST").is_some() {
        crate::modem_sound::self_test();
        return Ok(());
    }

    let cli = Cli::parse();
    let cfg_path = PathBuf::from(normalize_host_path(&cli.config));
    let is_default_cfg_path = cli.config == "config.toml";

    match cli.command.unwrap_or(Commands::Run {
        listen: None,
        era: None,
        modem: None,
        mode: None,
    }) {
        Commands::DedupCache => {
            let (cfg, _) = Config::load_or_create_default(&cfg_path, is_default_cfg_path)?;
            let stats = crate::cache_dedup::compact(&cfg.data_path()).await?;
            println!("Cache bodies: {} examined, {} linked, {} logical bytes shared, {} skipped",
                stats.examined, stats.linked, stats.shared_bytes, stats.skipped);
            Ok(())
        }
        Commands::Init { force } => {
            if cfg_path.exists() && !force {
                info!(
                    "config already exists at {} (pass --force to overwrite)",
                    cfg_path.display()
                );
            } else {
                std::fs::write(&cfg_path, EMBEDDED_EXAMPLE_CONFIG)
                    .with_context(|| format!("failed writing {}", cfg_path.display()))?;
                info!("wrote default configuration to {}", cfg_path.display());
            }
            let (cfg, _) = Config::load_or_create_default(&cfg_path, true)?;
            seed_default_sites_if_missing(&cfg.data_path())?;
            info!(
                "seeded starter retro sites in {}/sites/",
                cfg.data_path().display()
            );
            Ok(())
        }
        Commands::XfireLocalAdd { name } => {
            use std::io::BufRead;
            let (cfg, _) = Config::load_or_create_default(&cfg_path, is_default_cfg_path)?;
            let data = cfg.data_path();
            // Reject names allocated to AIM identities so the login namespace
            // stays unambiguous (AIM resolution is checked before standalone).
            let store = crate::mail_server::MailStore::new(&data)?;
            let bots = crate::bots::BotService::new(&data)?;
            let mut all = store.aim_account_emails().await;
            all.extend(bots.list().await.into_iter().map(|b| b.email));
            all.push("echo@hotmail.com".into());
            let mut names = aim_identity::AimNames::open(&data)?;
            names.reconcile(all.iter().map(String::as_str))?;
            let Some(key) = xfire_auth::name_key(&name) else {
                anyhow::bail!("Xfire name must be 1-32 ASCII alphanumerics, '-' or '_'")
            };
            if names.email(&key).is_some() {
                anyhow::bail!("`{key}` is allocated to an AIM identity; pick another name")
            }
            eprintln!("Creating a standalone Xfire account `{key}` (no mail account needed).");
            eprintln!("Enter a password on stdin (printable ASCII):");
            let mut password = String::new();
            std::io::stdin().lock().read_line(&mut password)?;
            let password = password.trim_end_matches(['\r', '\n']);
            let local = xfire_local::LocalAccounts::open(&data)?;
            let identity = local.create(&key, password).await?;
            println!("Standalone Xfire account `{key}` created (identity {identity}).");
            Ok(())
        }
        Commands::XfireLocalRemove { name } => {
            let (cfg, _) = Config::load_or_create_default(&cfg_path, is_default_cfg_path)?;
            let data = cfg.data_path();
            let local = xfire_local::LocalAccounts::open(&data)?;
            let Some(key) = xfire_auth::name_key(&name) else {
                anyhow::bail!("invalid Xfire name")
            };
            let identity = xfire_local::local_identity(&key);
            let removed = local.remove(&key).await?;
            if !removed {
                println!("No standalone Xfire account named `{key}`.");
                return Ok(());
            }
            // Reciprocal cleanup: strip the synthetic identity from every
            // mail-backed shared contact list.
            let store = crate::mail_server::MailStore::new(&data)?;
            let mut touched = 0usize;
            for email in store.aim_account_emails().await {
                if store.messenger_contacts(&email).await.iter().any(|c| c.eq_ignore_ascii_case(&identity)) {
                    let _ = store.remove_messenger_contact(&email, &identity).await;
                    touched += 1;
                }
            }
            println!("Standalone Xfire account `{key}` removed (cleaned {touched} shared contact lists).");
            Ok(())
        }
        Commands::AimNames => {
            let (cfg, _)=Config::load_or_create_default(&cfg_path,is_default_cfg_path)?;
            let data=cfg.data_path();let store=crate::mail_server::MailStore::new(&data)?;
            let bots=crate::bots::BotService::new(&data)?;
            let mut all=store.aim_account_emails().await;all.extend(bots.list().await.into_iter().map(|b|b.email));all.push("echo@hotmail.com".into());
            let mut names=aim_identity::AimNames::open(&data)?;names.reconcile(all.iter().map(String::as_str))?;all.sort();all.dedup();
            for email in all {if let Some(name)=names.screen_name(&email){println!("{name}  {email}");}if let Some(name)=names.friendly_name(&email){if Some(name)!=names.screen_name(&email){println!("{name}  {email}");}}}
            Ok(())
        }
        Commands::XfireEnroll { email } => {
            use std::io::BufRead;
            let (cfg, _) = Config::load_or_create_default(&cfg_path, is_default_cfg_path)?;
            let store=crate::mail_server::MailStore::new(&cfg.data_path())?;
            let email=email.trim().to_ascii_lowercase();
            let account_salt=store.aim_account_salt(&email).await.context("No account with that exact email address")?;
            let mut names=aim_identity::AimNames::open(&cfg.data_path())?;
            names.reconcile(std::iter::once(email.as_str()))?;
            let name=names.screen_name(&email).context("Xfire name could not be allocated for this account")?.to_owned();
            eprintln!("Enrolling the Xfire name `{name}` for {email}.");
            eprintln!("Enter a new Xfire-only password on stdin (do not reuse your email password):");
            let mut password=String::new();std::io::stdin().lock().read_line(&mut password)?;
            let password=password.trim_end_matches(['\r','\n']);
            xfire_auth::store_credential(&cfg.data_path(),&email,&name,password,&account_salt)?;
            println!("Xfire-only password enrolled for {email}");
            Ok(())
        }
        Commands::AimEnroll { email } => {
            use std::io::BufRead;
            let (cfg, _) = Config::load_or_create_default(&cfg_path, is_default_cfg_path)?;
            let store=crate::mail_server::MailStore::new(&cfg.data_path())?;
            let email=email.trim().to_ascii_lowercase();
            let account_salt=store.aim_account_salt(&email).await.context("No account with that exact email address")?;
            eprintln!("Enter a new AIM-only password on stdin (do not reuse your email password):");
            let mut password=String::new();std::io::stdin().lock().read_line(&mut password)?;
            let password=password.trim_end_matches(['\r','\n']);
            aim_auth::store_credential(&cfg.data_path(),&email,password,&account_salt)?;
            println!("AIM-only password enrolled for {email}");
            Ok(())
        }
        Commands::Feeds => {
            let (cfg, _) = Config::load_or_create_default(&cfg_path, is_default_cfg_path)?;
            let client = build_http_client()?;
            let state = AppState::new(&cfg, client)?;
            let total = refresh_all_feeds(&state, true).await;
            println!("RetroWeb RSS Aggregator — {total} live articles cached:");
            for st in state.rss_feed_status.read().await.iter() {
                println!(
                    "  [{}] {:<22} ({:<18}) -> {}",
                    if st.ok { "OK" } else { "!!" },
                    st.name,
                    st.category,
                    st.message
                );
            }
            Ok(())
        }
        Commands::Import {
            domain,
            era,
            max_pages,
        } => {
            let (cfg, _) = Config::load_or_create_default(&cfg_path, is_default_cfg_path)?;
            seed_default_sites_if_missing(&cfg.data_path())?;
            let client = build_http_client()?;
            let state = AppState::new(&cfg, client)?;
            info!("importing up to {max_pages} snapshots for {domain} (era {era})...");
            let saved = import_domain_from_wayback(&state, &domain, &era, max_pages).await?;
            for f in &saved {
                println!("  + {f}");
            }
            info!(
                "imported {} files into {}/sites/{}",
                saved.len(),
                state.data_dir.display(),
                domain
            );
            Ok(())
        }
        Commands::SpeakerTest => {
            crate::modem_sound::self_test();
            Ok(())
        }
        Commands::Status => {
            let (cfg, _) = Config::load_or_create_default(&cfg_path, is_default_cfg_path)?;
            let data_path = cfg.data_path();
            let client = build_http_client()?;
            let state = AppState::new(&cfg, client)?;
            let sites = list_local_sites(&data_path).await;
            let cache = summarize_cache(&data_path).await;
            let mail_accs = state.mail_store.list_accounts_summary().await;
            let pipe_str: Vec<&str> = cfg.pipeline_order.iter().map(|p| p.as_str()).collect();
            println!(
                "RetroWeb v{} Status ({})",
                env!("CARGO_PKG_VERSION"),
                host_os_label()
            );
            if let Some(exe) = current_program_path() {
                println!("  Executable          : {}", exe.display());
            }
            println!("  Listen Port         : {}", cfg.listen);
            println!("  Pipeline Order      : {}", pipe_str.join(" -> "));
            println!("  Upstream ProtoWeb   : {}", cfg.protoweb_proxy);
            println!(
                "  Browservice (:{:<2})   : {}",
                cfg.browservice_port,
                state.browservice.runtime_label()
            );
            println!(
                "  Emulated Startpages : {}",
                cfg.emulated_startpages.join(", ")
            );
            println!("  Mail Accounts       : {}", mail_accs.len());
            println!(
                "  Dynamic Legacy Apps : {}",
                state.dynamic_sites.list_sites().await.len()
            );
            println!("  Local Sites         : {}", sites.len());
            println!(
                "  Wayback Cache       : {} snapshots across {} domains ({} KB)",
                cache.total_files,
                cache.domains.len(),
                cache.total_bytes / 1024
            );
            Ok(())
        }
        Commands::Run {
            listen,
            era,
            modem,
            mode,
        } => {
            let (mut cfg, created) =
                Config::load_or_create_default(&cfg_path, is_default_cfg_path)?;
            if created {
                info!("created default configuration at {}", cfg_path.display());
            }
            if let Some(l) = listen {
                cfg.listen = l;
            }
            if let Some(e) = era {
                cfg.default_era = sanitize_era(&e);
            }
            if let Some(m) = modem {
                if let Some(parsed) = ModemProfile::from_str_loose(&m) {
                    cfg.modem_profile = parsed;
                } else {
                    warn!("unknown --modem '{}', keeping {:?}", m, cfg.modem_profile);
                }
            }
            if let Some(md) = mode {
                if let Some(parsed) = RoutingMode::from_str_loose(&md) {
                    cfg.default_mode = parsed;
                } else {
                    warn!("unknown --mode '{}', keeping {:?}", md, cfg.modem_profile);
                }
            }

            seed_default_sites_if_missing(&cfg.data_path())?;
            let client = build_http_client()?;
            let state = AppState::new(&cfg, client)?;
            state.docker_sites.spawn_idle_reaper();
            state.search_index.start();

            {
                let mut rt = state.settings.write().await;
                rt.default_era = cfg.default_era.clone();
                rt.modem_profile = cfg.modem_profile;
                rt.default_mode = cfg.default_mode;
            }

            if cfg.mail_enabled {
                spawn_mail_servers(
                    state.mail_store.clone(),
                    &cfg.smtp_listen,
                    &cfg.pop3_listen,
                    &cfg.imap_listen,
                    cfg.try_standard_mail_ports,
                )
                .await;
            }

            crate::cache_dedup::start_idle_backfill(&state.data_dir);
            spawn_background_rss_poller(state.clone());

            let listener = TcpListener::bind(&cfg.listen)
                .await
                .with_context(|| format!("failed binding TCP listener on {}", cfg.listen))?;
            let transparent_listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .context("failed binding private transparent-HTTP listener")?;
            let transparent_addr = match transparent_listener.local_addr()? {
                std::net::SocketAddr::V4(addr) => SocketAddrV4::new(*addr.ip(), addr.port()),
                std::net::SocketAddr::V6(_) => unreachable!("bound explicitly to IPv4 localhost"),
            };
            // Warm the optional domain index in the background so its count is
            // visible at startup without delaying the listener or status API.
            let index_state = state.clone();
            tokio::spawn(async move {
                let _ = index_state.noproto_index.contains(&index_state.data_dir, "").await;
            });
            modem_runtime::spawn_modem_service(state.clone(), transparent_addr);
            // The SIP modem answers inbound calls: a SIP line terminal turns
            // an analog modem's call into SIP, and the modem DSP behind it
            // answers the tones and hands the data to the same services the
            // serial modem uses. The manager watches the settings, so
            // enabling SIP in the WebUI takes effect without a restart.
            modem_sip::spawn_sip_service(state.clone(), transparent_addr);
            // External SIP lines: each line registers an account at a SIP
            // provider and answers the delivered calls with the modem for
            // the number it is attached to.
            sip_line::spawn_sip_lines(state.clone(), transparent_addr);
            // The local OSCAR service and routed PPP interception are on by
            // default. It only binds loopback; external listeners are opt-in.
            let bind=std::env::var("RETROWEB_AIM_LISTEN").unwrap_or_else(|_| "127.0.0.1:5190".into());
            if !bind.eq_ignore_ascii_case("off") {
                let aim_state=state.clone();let advertised=std::env::var("RETROWEB_AIM_ADVERTISED").ok();
                tokio::spawn(async move {if let Err(error)=aim_server::serve(aim_state,bind,advertised).await {warn!(?error,"AIM listener failed");}});
            }
            // The local Xfire service. Unencrypted legacy protocol, same
            // loopback default and opt-out as AIM.
            let xfire_bind=std::env::var("RETROWEB_XFIRE_LISTEN").unwrap_or_else(|_| "0.0.0.0:25999".into());
            if !xfire_bind.eq_ignore_ascii_case("off") {
                let xfire_state=state.clone();
                tokio::spawn(async move {if let Err(error)=xfire_server::serve(xfire_state,xfire_bind).await {warn!(%error,"Xfire listener failed");}});
            }
            let native_messenger_state = state.clone();
            tokio::spawn(async move {
                let native_listener = match TcpListener::bind((Ipv4Addr::LOCALHOST, 1863)).await {
                    Ok(listener) => listener,
                    Err(error) => {
                        warn!(%error, "native MSN listener unavailable; dial-up direct MSN will not work");
                        return;
                    }
                };
                info!("native MSN TCP listener ready on 127.0.0.1:1863");
                loop {
                    match native_listener.accept().await {
                        Ok((stream, peer)) => {
                            let state = native_messenger_state.clone();
                            tokio::spawn(async move {
                                if let Err(error) = state
                                    .messenger
                                    .handle_native_connection(stream, &state.mail_store)
                                    .await
                                {
                                    tracing::debug!(%peer, %error, "native MSN connection ended");
                                }
                            });
                        }
                        Err(error) => warn!(%error, "native MSN listener accept failed"),
                    }
                }
            });
            let bound = listener.local_addr()?;
            let pipe_names: Vec<&str> = state
                .settings
                .read()
                .await
                .pipeline_order
                .iter()
                .map(|p| p.as_str())
                .collect();
            let mp = state.mail_store.active_ports.read().await.clone();

            info!("======================================================================");
            info!(
                " RetroWeb v{} ready on {} [{}]",
                env!("CARGO_PKG_VERSION"),
                bound,
                host_os_label()
            );
            info!("  * HTTP & FTP Forward Proxy : {}", bound);
            info!(
                "  * Transparent HTTP Capture : {} (PPP guest TCP/80)",
                transparent_addr
            );
            info!("  * Web Navigator & Studio   : http://{}/", bound);
            info!(
                "  * Browservice Virtual Port : http://<site>:{}/ (proxy or routed PPP, {})",
                cfg.browservice_port,
                state.browservice.runtime_label()
            );
            info!(
                "  * Mail Servers (SMTP/POP3/IMAP4) : SMTP {:?} | POP3 {:?} | IMAP4 {:?}",
                mp.smtp, mp.pop3, mp.imap
            );
            info!("  * Emulated Startpages & Mail     : msn.com | hotmail.com | yahoo.com | google.com");
            info!("                                     prodigy.com | aol.com | mindspring.com | netscape.com");
            info!("  * Proxy Pipeline Order     : {}", pipe_names.join(" -> "));
            info!("======================================================================");

            loop {
                tokio::select! {
                    accept_res = listener.accept() => {
                        match accept_res {
                            Ok((stream, peer)) => {
                                let st = state.clone();
                                tokio::spawn(async move {
                                    handle_client_connection(stream, peer.to_string(), st).await;
                                });
                            }
                            Err(e) => {
                                warn!("TCP accept error: {e}");
                            }
                        }
                    }
                    transparent_res = transparent_listener.accept() => {
                        match transparent_res {
                            Ok((stream, peer)) => {
                                let st = state.clone();
                                tokio::spawn(async move {
                                    handle_transparent_client_connection(stream, peer.to_string(), st).await;
                                });
                            }
                            Err(e) => {
                                warn!("transparent HTTP accept error: {e}");
                            }
                        }
                    }
                    _ = shutdown_signal() => {
                        info!("shutting down RetroWeb...");
                        if !state.cache_writes.flush(std::time::Duration::from_secs(5)).await { warn!("cache writes still pending at shutdown"); }
                        // Publish the current RAM index batches if the drive is responsive;
                        // never wait for the full maintenance backlog on exit.
                        state.search_index.request_shutdown();
                        crate::cache_dedup::request_shutdown();
                        let _=tokio::time::timeout(std::time::Duration::from_secs(1),async {
                            while !state.search_index.shutdown_finished() || !crate::cache_dedup::shutdown_finished() {
                                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                            }
                        }).await;
                        break;
                    }
                }
            }
            Ok(())
        }
    }
}

/// Resolve when the process is asked to stop. Both SIGINT (Ctrl+C) and
/// SIGTERM (the signal service managers and test harnesses send) end the
/// run, so a terminated server releases its listening sockets instead of
/// lingering as an orphan.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut term = match signal(SignalKind::terminate()) {
            Ok(stream) => stream,
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
                return;
            }
        };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn build_http_client() -> Result<reqwest::Client> {
    http_client_builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::limited(6))
        .build()
        .context("failed initializing HTTPS client")
}
