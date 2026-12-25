//! `azazel screen status|install|remove`: Cua Driver, the helper of the `screen` tool.

use azazel_browser::screen::cua::install::Install;
use azazel_browser::screen::cua::pin::VERSION;
use azazel_core::Paths;
use tokio_util::sync::CancellationToken;

use crate::cli::ScreenAction;
use crate::print::{EXIT_FAILED, EXIT_OK};

/// Runs `azazel screen …`.
pub async fn run(action: &ScreenAction, paths: &Paths) -> u8 {
    let driver = Install::new(paths.cua_driver_dir());
    let result = match action {
        ScreenAction::Status => status(&driver).await,
        ScreenAction::Install => install(&driver).await,
        ScreenAction::Remove => driver
            .remove()
            .map(|()| println!("Cua Driver is not installed any more")),
    };
    match result {
        Ok(()) => EXIT_OK,
        Err(why) => {
            eprintln!("azazel: screen: {why}");
            EXIT_FAILED
        }
    }
}

async fn status(driver: &Install) -> Result<(), String> {
    let Some(pin) = driver.pin() else {
        println!("Cua Driver is not available on this platform yet");
        return Ok(());
    };
    match driver.verified().await? {
        Some(path) => println!("Cua Driver {VERSION} is installed: {}", path.display()),
        None => println!(
            "Cua Driver {VERSION} is not installed; `azazel screen install` downloads it ({} MB)",
            pin.size.div_ceil(1_000_000)
        ),
    }
    Ok(())
}

async fn install(driver: &Install) -> Result<(), String> {
    if let Some(pin) = driver.pin()
        && !matches!(driver.verified().await, Ok(Some(_)))
    {
        println!(
            "downloading Cua Driver {VERSION} ({} MB)...",
            pin.size.div_ceil(1_000_000)
        );
    }
    // Ctrl+C ends the download and leaves nothing behind.
    let cancel = CancellationToken::new();
    let interrupt = cancel.clone();
    let watch = tokio::spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            interrupt.cancel();
        }
    });
    let installed = driver.install(&cancel).await;
    watch.abort();
    println!("Cua Driver {VERSION} is installed: {}", installed?.display());
    Ok(())
}
