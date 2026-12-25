#![forbid(unsafe_code)]

mod admin_fs;
mod app;
mod archive;
mod cli;
mod commands;
mod features;
mod file_manager_dbus;
mod gvfs_fs;
mod history_store;
mod icons;
mod list_model;
mod omarchy;
mod pdf;
mod session;
mod terminal;
mod updates;

use std::error::Error;
use std::time::Instant;

use relm4::RelmApp;
use relm4::gtk::prelude::ApplicationExt;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

use app::{AppInit, AppModel};
use cli::ParseOutcome;
use session::SessionWorker;

pub(crate) const APP_NAME: &str = "Commander";
pub(crate) const APP_ID: &str = "com.agentejo.Commander";

fn main() {
    if let Err(error) = run() {
        eprintln!("{APP_NAME}: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    relm4::gtk::glib::set_application_name(APP_NAME);
    let started = Instant::now();
    updates::executable();
    let options = match cli::parse()? {
        ParseOutcome::Help => {
            println!("{}", cli::help());
            return Ok(());
        }
        ParseOutcome::Version => {
            println!("{APP_NAME} {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        ParseOutcome::InstallUpdate { version, folder } => {
            dualpane_core::i18n::use_system_language();
            if let Err(error) = updates::install_as_administrator(&version, &folder) {
                // Commander shows this text in its window.
                eprintln!("{}", error.message);
                std::process::exit(1);
            }
            return Ok(());
        }
        ParseOutcome::Run(options) => options,
    };
    if !options.new_window
        && !options.benchmark_mode
        && !options.quit_after_first_paint
        && !options.profile_startup
    {
        let mut folders = Vec::new();
        if let Some(left) = &options.left
            && options.reveal_left.is_none()
        {
            folders.push(left.clone());
        }
        if let Some(right) = &options.right {
            folders.push(right.clone());
        }
        folders.extend(options.extra_folders.iter().cloned());
        if file_manager_dbus::try_forward_to_running_instance(
            &folders,
            options.reveal_left.as_ref(),
        ) {
            return Ok(());
        }
    }
    setup_tracing(options.profile_startup)?;
    // A language chosen in Settings replaces this once the session is read.
    dualpane_core::i18n::use_system_language();
    let (session_worker, startup) = SessionWorker::start()?;
    tracing::info!(
        platform = dualpane_platform::platform_family(),
        "starting Commander"
    );

    let gtk_args = vec![
        std::env::args()
            .next()
            .unwrap_or_else(|| "commander".to_owned()),
    ];
    let flags = if options.new_window {
        relm4::gtk::gio::ApplicationFlags::NON_UNIQUE
    } else {
        relm4::gtk::gio::ApplicationFlags::empty()
    };
    let application = relm4::adw::Application::new(Some(APP_ID), flags);
    application.connect_startup(|_| {
        // GTK has applied the region's settings by now.
        let sample = relm4::gtk::glib::format_size(1_500);
        dualpane_core::i18n::use_decimal_comma(sample.contains(','));
    });
    RelmApp::from_app(application)
        .with_args(gtk_args)
        .run::<AppModel>(AppInit {
            options,
            session_worker,
            session: startup.session,
            keymap_overrides: startup.keymap_overrides,
            history: startup.history,
            history_warning: startup.history_warning,
            started,
        });
    updates::restart_if_requested()?;
    Ok(())
}

#[cfg(not(feature = "tracy"))]
fn setup_tracing(profile_startup: bool) -> Result<(), Box<dyn Error>> {
    let default = if profile_startup {
        "commander=debug,dualpane=debug"
    } else {
        "commander=info,dualpane=info"
    };
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default)))
        .with(tracing_subscriber::fmt::layer())
        .try_init()?;
    Ok(())
}

#[cfg(feature = "tracy")]
fn setup_tracing(profile_startup: bool) -> Result<(), Box<dyn Error>> {
    let default = if profile_startup {
        "commander=debug,dualpane=debug"
    } else {
        "commander=info,dualpane=info"
    };
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default)))
        .with(tracing_subscriber::fmt::layer())
        .with(tracing_tracy::TracyLayer::default())
        .try_init()?;
    Ok(())
}

#[cfg(test)]
#[allow(dead_code)]
#[path = "../../vfs/tests/support/fault_fs.rs"]
mod fault_fs;
