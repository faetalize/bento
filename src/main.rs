#[macro_use]
extern crate tracing;

use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Read as _, Write};
use std::os::fd::FromRawFd;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::{env, mem, process};

use anyhow::Context as _;
use bento_ipc::socket::SOCKET_PATH_ENV;
use calloop::EventLoop;
use clap::{CommandFactory, Parser};
use clap_complete::Shell;
use clap_complete_nushell::Nushell;
use directories::ProjectDirs;
use niri::cli::{Cli, CompletionShell, Sub};
#[cfg(feature = "dbus")]
use niri::dbus;
use niri::ipc::client::handle_msg;
use niri::niri::State;
use niri::utils::spawning::{
    spawn, spawn_sh, store_and_increase_nofile_rlimit, CHILD_DISPLAY, CHILD_ENV,
    REMOVE_ENV_RUST_BACKTRACE, REMOVE_ENV_RUST_LIB_BACKTRACE,
};
use niri::utils::{cause_panic, link_niri_config, version, watcher, xwayland, IS_SYSTEMD_SERVICE};
use niri_config::{Config, ConfigPath};
use sd_notify::NotifyState;
use smithay::reexports::wayland_server::Display;
use tracing_subscriber::EnvFilter;

const DEFAULT_LOG_FILTER: &str = "niri=debug,bento=debug,smithay::backend::renderer::gles=error";

#[cfg(feature = "profile-with-tracy-allocations")]
#[global_allocator]
static GLOBAL: tracy_client::ProfiledAllocator<std::alloc::System> =
    tracy_client::ProfiledAllocator::new(std::alloc::System, 100);

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Before anything changes the environment, so that a restart starts the same way.
    niri::handover::remember_startup();

    // Set backtrace defaults if not set.
    if env::var_os("RUST_BACKTRACE").is_none() {
        env::set_var("RUST_BACKTRACE", "1");
        REMOVE_ENV_RUST_BACKTRACE.store(true, Ordering::Relaxed);
    }
    if env::var_os("RUST_LIB_BACKTRACE").is_none() {
        env::set_var("RUST_LIB_BACKTRACE", "0");
        REMOVE_ENV_RUST_LIB_BACKTRACE.store(true, Ordering::Relaxed);
    }

    let directives = env::var("RUST_LOG").unwrap_or_else(|_| DEFAULT_LOG_FILTER.to_owned());
    let env_filter = EnvFilter::builder().parse_lossy(directives);
    tracing_subscriber::fmt()
        .compact()
        .with_writer(io::stderr)
        .with_env_filter(env_filter)
        .with_ansi_sanitization(false)
        .init();

    if env::var_os("NOTIFY_SOCKET").is_some() {
        IS_SYSTEMD_SERVICE.store(true, Ordering::Relaxed);

        #[cfg(not(feature = "systemd"))]
        warn!(
            "running as a systemd service, but systemd support is compiled out. \
             Are you sure you did not forget to set `--features systemd`?"
        );
    }

    let cli = Cli::parse();

    if cli.session {
        // If we're starting as a session, assume that the intention is to start on a TTY unless
        // this is a WSL environment. Remove DISPLAY, WAYLAND_DISPLAY or WAYLAND_SOCKET from our
        // environment if they are set, since they will cause the winit backend to be selected
        // instead.
        if env::var_os("WSL_DISTRO_NAME").is_none() {
            if env::var_os("DISPLAY").is_some() {
                warn!("running as a session but DISPLAY is set, removing it");
                env::remove_var("DISPLAY");
            }
            if env::var_os("WAYLAND_DISPLAY").is_some() {
                warn!("running as a session but WAYLAND_DISPLAY is set, removing it");
                env::remove_var("WAYLAND_DISPLAY");
            }
            if env::var_os("WAYLAND_SOCKET").is_some() {
                warn!("running as a session but WAYLAND_SOCKET is set, removing it");
                env::remove_var("WAYLAND_SOCKET");
            }
        }

        // Set the current desktop for xdg-desktop-portal.
        // Include "niri" so that tools and portal configs targeting niri keep working.
        env::set_var("XDG_CURRENT_DESKTOP", "bento:niri");
        // Ensure the session type is set to Wayland for xdg-autostart and Qt apps.
        env::set_var("XDG_SESSION_TYPE", "wayland");
    }

    // Handle subcommands.
    if let Some(subcommand) = cli.subcommand {
        match subcommand {
            Sub::Validate { config } => {
                tracy_client::Client::start();

                let config = config_path(config).load().config?;
                if let Err(problems) = niri::layout::tiling::engine::check(&config) {
                    for problem in &problems {
                        error!("{problem}");
                    }
                    return Err(
                        anyhow::anyhow!("the layout engine doesn't match the config").into(),
                    );
                }
                // Which chords another action takes over, with bento's and the engine's defaults:
                // no shell runs here, so the shell's aren't known.
                let mod_key = config.input.mod_key.unwrap_or(niri_config::ModKey::Super);
                let mut defaults = niri_config::bind_set::bento_defaults().to_vec();
                defaults.extend(niri::layout::tiling::engine::default_binds());
                let resolved =
                    niri_config::bind_set::resolve(&config.binds.0, &config.unbound, &defaults);
                for taken in &resolved.taken_over {
                    let key = niri::ui::hotkey_overlay::key_name(false, mod_key, &taken.bind.key);
                    let whose = if taken.default { "default" } else { "bind" };
                    let by = match taken.by {
                        niri_config::bind_set::Declarer::Bento => "bento's",
                        niri_config::bind_set::Declarer::Engine => "the engine's",
                        niri_config::bind_set::Declarer::Shell => "the shell's",
                    };
                    info!("{key}: {by} bind takes it over from a {whose}");
                }
                info!("config is valid");
                return Ok(());
            }
            Sub::MigrateFromNiri { path, config } => {
                migrate_from_niri(path, config)?;
                return Ok(());
            }
            Sub::Msg {
                msg,
                json,
                print_request,
            } => {
                handle_msg(msg, json, print_request)?;
                return Ok(());
            }
            Sub::HandoverVersions => {
                println!("{}", niri::handover::versions());
                return Ok(());
            }
            Sub::HandoverCheck => {
                let mut json = Vec::new();
                io::stdin().read_to_end(&mut json)?;
                if let Err(err) = niri::handover::check(&json) {
                    // One line, which the build asking reports.
                    eprintln!("{err:#}");
                    process::exit(1);
                }
                return Ok(());
            }
            Sub::Panic => cause_panic(),
            Sub::Completions { shell } => {
                match shell {
                    CompletionShell::Nushell => {
                        clap_complete::generate(
                            Nushell,
                            &mut Cli::command(),
                            "bento",
                            &mut io::stdout(),
                        );
                    }
                    other => {
                        let generator = Shell::try_from(other).unwrap();
                        clap_complete::generate(
                            generator,
                            &mut Cli::command(),
                            "bento",
                            &mut io::stdout(),
                        );
                    }
                }
                return Ok(());
            }
        }
    }

    // Carry on from the previous image, when this one was started by a restart.
    niri::handover::receive();
    niri::handover::install_fallback_hook();

    // Needs to be done before starting Tracy, so that it applies to Tracy's threads.
    niri::utils::signals::block_early().unwrap();

    // Avoid starting Tracy for the `bento msg` code path since starting/stopping Tracy is a bit
    // slow.
    tracy_client::Client::start();

    // In on-demand mode, we must shut down Tracy manually to terminate the connection cleanly.
    // Do it from a Drop impl here, so that it runs after the Drop code for all of the state created
    // below, because some of those Drop impls themselves create Tracy spans.
    let _shutdown_tracy = ShutdownTracy;

    info!("starting version {}", &version());

    // Load the config.
    let config_path = config_path(cli.config);
    env::remove_var("NIRI_CONFIG");
    let (config_created_at, config_load_result) = config_path.load_or_create();
    // An explicit config path means the config lives somewhere else, so leave ~/.config/niri alone.
    if let (true, ConfigPath::Regular { user_path, .. }) = (cli.session, &config_path) {
        link_niri_config(user_path);
    }
    let config_errored = config_load_result.config.is_err();
    let mut config = config_load_result.config.unwrap_or_else(|err| {
        warn!("{err:?}");
        Config::load_default()
    });
    let mut config_includes = config_load_result.includes;

    // Deprecated settings in the user's config are rewritten, once.
    if let (false, ConfigPath::Regular { user_path, .. }) = (config_errored, &config_path) {
        let mut changed = false;
        // The control center's capture commands move to the config.
        if let Some(shell_file) = config.shell_settings_file.clone() {
            match niri::capture::move_capture_settings(&config, user_path, &shell_file) {
                Ok(true) => {
                    info!("moved the control center's capture commands to the config");
                    changed = true;
                }
                Ok(false) => (),
                Err(err) => warn!("error moving the control center's capture commands: {err:?}"),
            }
        }
        // The retired bento-shell program becomes bento's own shell.
        match niri::shell::retire_bento_shell(user_path) {
            Ok(true) => {
                info!("rewrote `shell \"bento-shell\"` in the config to bento's own shell");
                changed = true;
            }
            Ok(false) => (),
            Err(err) => warn!("error rewriting `shell \"bento-shell\"` in the config: {err:?}"),
        }
        if changed {
            let reloaded = config_path.load();
            match reloaded.config {
                Ok(moved) => {
                    config = moved;
                    config_includes = reloaded.includes;
                }
                Err(err) => warn!("{err:?}"),
            }
        }
    }

    let spawn_at_startup = mem::take(&mut config.spawn_at_startup);
    let spawn_sh_at_startup = mem::take(&mut config.spawn_sh_at_startup);
    *CHILD_ENV.write().unwrap() = mem::take(&mut config.environment);

    store_and_increase_nofile_rlimit();

    // Create the main event loop.
    let mut event_loop = EventLoop::<State>::try_new().unwrap();

    // Handle Ctrl+C and other signals.
    niri::utils::signals::listen(&event_loop.handle());

    // Create the compositor.
    let display = Display::new().unwrap();

    // Increase the buffer size so that it's harder to crash a frozen client with a 1000 Hz mouse.
    set_default_max_buffer_size(&display, 1024 * 1024);

    let mut state = State::new(
        config,
        event_loop.handle(),
        event_loop.get_signal(),
        display,
        false,
        true,
        cli.session,
    )
    .unwrap();

    if let Some(recorder) = state.niri.recorder {
        niri::handover::set_live_recorder(recorder);
    }
    // The apps the previous image handed over carry on here, once the monitors are there.
    niri::handover::restore_clients(&mut event_loop, &mut state);

    // Set WAYLAND_DISPLAY for children.
    let socket_name = state.niri.socket_name.as_deref().unwrap();
    env::set_var("WAYLAND_DISPLAY", socket_name);
    info!(
        "listening on Wayland socket: {}",
        socket_name.to_string_lossy()
    );

    // Set BENTO_SOCKET for children.
    if let Some(ipc) = &state.niri.ipc_server {
        let socket_path = ipc.socket_path.as_deref().unwrap();
        env::set_var(SOCKET_PATH_ENV, socket_path);
        info!("IPC listening on: {}", socket_path.to_string_lossy());
    }

    // Setup xwayland-satellite integration.
    xwayland::satellite::setup(&mut state);
    if let Some(satellite) = &state.niri.satellite {
        let name = satellite.display_name();
        *CHILD_DISPLAY.write().unwrap() = Some(name.to_owned());
        env::set_var("DISPLAY", name);
        info!("listening on X11 socket: {name}");
    } else {
        // Avoid spawning children in the host X11.
        env::remove_var("DISPLAY");
    }

    if cli.session {
        // We're starting as a session. Import our variables.
        import_environment();

        // Inhibit power key handling so we can suspend on it.
        #[cfg(feature = "dbus")]
        if !state.niri.config.borrow().input.disable_power_key_handling {
            if let Err(err) = state.niri.inhibit_power_key() {
                warn!("error inhibiting power key: {err:?}");
            }
        }
    }

    #[cfg(feature = "dbus")]
    dbus::DBusServers::start(&mut state, cli.session);

    #[cfg(feature = "dbus")]
    if cli.session {
        state.niri.a11y.start();
    }

    if env::var_os("NIRI_DISABLE_SYSTEM_MANAGER_NOTIFY").is_none_or(|x| x != "1") {
        // Notify systemd we're ready.
        if let Err(err) = sd_notify::notify(&[NotifyState::Ready]) {
            warn!("error notifying systemd: {err:?}");
        };

        // Send ready notification to the NOTIFY_FD file descriptor.
        if let Err(err) = notify_fd() {
            warn!("error notifying fd: {err:?}");
        }
    }

    watcher::setup(&mut state, &config_path, config_includes);

    // Spawn commands from cli and auto-start. A restart carries on the session, which already ran
    // them.
    if !niri::handover::is_resumed() {
        spawn(cli.command, None);

        for elem in spawn_at_startup {
            spawn(elem.command, None);
        }
        for elem in spawn_sh_at_startup {
            spawn_sh(elem.command, None);
        }
    }
    state.niri.update_shell();

    // Show the config error notification right away if needed.
    if config_errored {
        state.niri.config_error_notification.show();
        state.ipc_config_loaded(true);
    } else if let Some(path) = config_created_at {
        state.niri.config_error_notification.show_created(path);
    }

    // Run the compositor.
    event_loop
        .run(None, &mut state, |state| state.refresh_and_flush_clients())
        .unwrap();

    Ok(())
}

fn import_environment() {
    let variables = [
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE",
        SOCKET_PATH_ENV,
    ]
    .join(" ");

    let mut init_system_import = String::new();
    if cfg!(feature = "systemd") {
        write!(
            init_system_import,
            "systemctl --user import-environment {variables};"
        )
        .unwrap();
    }
    if cfg!(feature = "dinit") {
        write!(init_system_import, "dinitctl setenv {variables};").unwrap();
    }

    let rv = Command::new("/bin/sh")
        .args([
            "-c",
            &format!(
                "{init_system_import}\
                 hash dbus-update-activation-environment 2>/dev/null && \
                 dbus-update-activation-environment {variables}"
            ),
        ])
        .spawn();
    // Wait for the import process to complete, otherwise services will start too fast without
    // environment variables available.
    match rv {
        Ok(mut child) => match child.wait() {
            Ok(status) => {
                if !status.success() {
                    warn!("import environment shell exited with {status}");
                }
            }
            Err(err) => {
                warn!("error waiting for import environment shell: {err:?}");
            }
        },
        Err(err) => {
            warn!("error spawning shell to import environment: {err:?}");
        }
    }
}

fn env_config_path() -> Option<PathBuf> {
    env::var_os("NIRI_CONFIG")
        .filter(|x| !x.is_empty())
        .map(PathBuf::from)
}

fn default_config_path() -> Option<PathBuf> {
    let Some(dirs) = ProjectDirs::from("", "", "bento") else {
        warn!("error retrieving home directory");
        return None;
    };

    let mut path = dirs.config_dir().to_owned();
    path.push("config.kdl");
    Some(path)
}

fn default_niri_config_path() -> Option<PathBuf> {
    let dirs = ProjectDirs::from("", "", "niri")?;
    Some(dirs.config_dir().join("config.kdl"))
}

fn system_config_path() -> PathBuf {
    PathBuf::from("/etc/bento/config.kdl")
}

fn config_path(cli_path: Option<PathBuf>) -> ConfigPath {
    if let Some(explicit) = cli_path.or_else(env_config_path) {
        return ConfigPath::Explicit(explicit);
    }

    let system_path = system_config_path();

    if let Some(user_path) = default_config_path() {
        ConfigPath::Regular {
            user_path,
            system_path,
        }
    } else {
        // Couldn't find the home directory, or whatever.
        ConfigPath::Explicit(system_path)
    }
}

/// Converts a niri config into bento's, writes it, and says what couldn't be converted.
fn migrate_from_niri(niri_path: Option<PathBuf>, config: Option<PathBuf>) -> anyhow::Result<()> {
    let niri_path = niri_path
        .or_else(default_niri_config_path)
        .context("error retrieving the home directory; give the path to niri's config")?;
    let text = fs::read_to_string(&niri_path)
        .with_context(|| format!("error reading {}", niri_path.display()))?;
    let conversion = niri_config::convert::convert(&text)
        .map_err(|err| anyhow::anyhow!("{err:?}"))
        .with_context(|| format!("error parsing {}", niri_path.display()))?;

    let target = match config_path(config) {
        ConfigPath::Explicit(path) => path,
        ConfigPath::Regular { user_path, .. } => user_path,
    };
    let written = niri_config::convert::write(&conversion, &target)
        .with_context(|| format!("error writing {}", target.display()))?;

    println!("Converted {}.", niri_path.display());
    for backup in &written.backups {
        println!("Kept the previous file as {}.", backup.display());
    }
    println!("Wrote {}.", written.config.display());
    println!("Wrote {}.", written.engine.display());
    if !conversion.notes.is_empty() {
        println!();
        println!("Not everything could be converted:");
        for note in &conversion.notes {
            println!("- {note}");
        }
    }
    println!();
    println!("Run `bento validate` to check the result.");
    Ok(())
}

fn notify_fd() -> anyhow::Result<()> {
    let fd = match env::var("NOTIFY_FD") {
        Ok(notify_fd) => notify_fd.parse()?,
        Err(env::VarError::NotPresent) => return Ok(()),
        Err(err) => return Err(err.into()),
    };
    env::remove_var("NOTIFY_FD");
    let mut notif = unsafe { File::from_raw_fd(fd) };
    notif.write_all(b"READY=1\n")?;
    Ok(())
}

// The wayland-server crate has set_default_max_buffer_size() under a libwayland_1_23 feature, but
// this hard-requires libwayland-server >= 1.23 which is not present on e.g. Ubuntu 24.04. Since
// calling this is an optional enhancement, do it optionally at runtime.
fn set_default_max_buffer_size(display: &Display<State>, size: usize) {
    use std::ffi::c_void;

    unsafe {
        // RTLD_NOLOAD ensures we only get a handle to the libwayland-server that wayland-rs has
        // already loaded into this process, rather than potentially pulling in a different copy.
        let lib = libc::dlopen(
            c"libwayland-server.so.0".as_ptr(),
            libc::RTLD_LAZY | libc::RTLD_NOLOAD,
        );
        if lib.is_null() {
            // It's not really expected that this can happen, maybe if some distro changes the
            // library name?
            warn!("cannot set default max buffer size: libwayland-server.so.0 is not loaded");
            return;
        }

        let sym = libc::dlsym(lib, c"wl_display_set_default_max_buffer_size".as_ptr());
        if sym.is_null() {
            // Expected on libwayland-server < 1.23.
            trace!("wl_display_set_default_max_buffer_size is missing; skipping");
        } else {
            let func: unsafe extern "C" fn(*mut c_void, libc::size_t) = std::mem::transmute(sym);
            let display_ptr = display.handle().backend_handle().display_ptr();
            func(display_ptr.cast(), size);
        }

        libc::dlclose(lib);
    }
}

struct ShutdownTracy;
impl Drop for ShutdownTracy {
    fn drop(&mut self) {
        #[cfg(feature = "profile-with-tracy-ondemand")]
        unsafe {
            tracy_client::sys::___tracy_shutdown_profiler();
        }
    }
}
