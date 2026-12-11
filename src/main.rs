// No console window behind the app on Windows (release builds; a dev build
// keeps one for its log).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod app;
mod app_cli;
mod backlog;
mod bot_menu_bar;
mod bots;
mod browser;
#[cfg(target_os = "macos")]
mod computer_use;
mod db;
pub mod external_editor;
mod git;
mod github;
mod github_accounts;
mod gpu_trim;
mod helper_turn;
mod hotkey;
mod ipc;
mod jira;
mod launch;
mod logging;
pub mod mcp;
mod monocode_import;
mod notifications;
mod project_search;
mod pty_host;
mod races;
mod rate_limits;
mod remote;
mod schedule;
mod settings;
mod skills;
mod sounds;
mod startup_trace;
mod storage;
mod terminal_process;
mod thread_files;
mod ui;
mod updater;
mod work_items;
mod workspace;

use bencode_core::harness;
// `crate::keychain`: the Keychain reads only macOS makes.
#[cfg_attr(not(target_os = "macos"), allow(unused_imports))]
use bencode_core::keychain;

use gpui::{App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, point, size};

fn main() {
    // A GUI app has no console of its own; the modes below that print
    // (`bencode app`, the askpass) write to their caller's.
    #[cfg(windows)]
    attach_parent_console();
    startup_trace::init();
    // The terminal host and the dock's attach clients are this binary too.
    if let Some(code) = pty_host::run_from_args() {
        std::process::exit(code);
    }
    // So are the local MCP tool servers that BenCode offers agents.
    if let Some(code) = browser::run_from_args() {
        std::process::exit(code);
    }
    #[cfg(target_os = "macos")]
    if let Some(code) = computer_use::run_from_args() {
        std::process::exit(code);
    }
    if let Some(code) = backlog::mcp::run_from_args() {
        std::process::exit(code);
    }
    if let Some(code) = jira::mcp::run_from_args() {
        std::process::exit(code);
    }
    // And `bencode app`, which a Bot's agent runs to reach the app.
    if let Some(code) = app_cli::run_from_args() {
        std::process::exit(code);
    }
    // And the askpass OpenSSH runs while Settings connects a machine.
    if let Some(code) = remote::askpass::run_from_env() {
        std::process::exit(code);
    }
    logging::init();
    // A restart into an update waits for the old process, then clears what
    // the update moved aside.
    #[cfg(windows)]
    updater::finish_previous_update();
    // Before any window: the taskbar groups windows under the id the
    // process has when they open, and toasts are filed under it.
    #[cfg(windows)]
    notifications::register_app_id();
    startup_trace::mark("main");
    // Read while the app starts; git launches use it once it is known.
    bencode_core::login_path::resolve_in_background();
    // The data folder is read while GPUI sets the platform up.
    let launch = launch::start();

    #[cfg(windows)]
    let application = gpui::Application::with_platform(std::rc::Rc::new(
        gpui_windows::WindowsPlatform::new(false).expect("failed to initialize Windows platform"),
    ));
    #[cfg(not(windows))]
    let application = gpui_platform::application();
    let application = application.with_assets(ui::icons::Assets);
    startup_trace::mark("application created");
    // The Dock icon with no window on screen (hidden or minimized): bring
    // BenCode's window back.
    application.on_reopen(|cx| {
        ui::native_window::activate_app(cx);
        for window in cx.windows() {
            if let Err(err) = window.update(cx, |_, window, _| window.activate_window()) {
                log::warn!("could not show the window: {err:#}");
            }
        }
    });
    application
        .run(|cx: &mut App| {
            startup_trace::mark("application launched");
            // Without bencode-ui's icons and theme nothing can be drawn.
            if let Err(err) = bencode_ui::init(cx) {
                log::error!("bencode-ui init failed: {err:#}");
                cx.quit();
                return;
            }
            app::commands::install(cx);
            // Read on its own thread since `main` began; most launches find
            // it done.
            let mut launch = launch.wait();
            startup_trace::mark("data folder read");
            let saved = &launch.settings;
            let system_dark = app::is_dark_appearance(cx.window_appearance());
            let appearance = app::appearance_prefs(saved);
            ui::theme::install(
                app::theme_mode(saved.theme, system_dark),
                &appearance.tint,
                appearance.user_accent(),
                cx,
            );
            ui::appearance::AppearanceTokens::set(appearance.tokens(), cx);

            let bounds = Bounds::centered(
                None,
                size(ui::scale::real_px(1200.0), ui::scale::real_px(780.0)),
                cx,
            );
            // The frame bench and the window's pictures draw it by hand
            // (`app/frame_bench.rs`, `app/snapshot.rs`): never shown, it
            // takes no keyboard and no stray input changes what they draw.
            let shown = !(app::frame_bench::enabled() || app::snapshots_enabled());
            let options = WindowOptions {
                show: shown,
                focus: shown,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("BenCode".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(
                        ui::scale::real_px(12.0),
                        ui::scale::real_px(14.0),
                    )),
                }),
                window_min_size: Some(size(
                    ui::scale::real_px(880.0),
                    ui::scale::real_px(560.0),
                )),
                // The title bar's drag regions move the window themselves
                // (`ui/window_drag.rs`), so dragging a tab no longer does.
                app_owns_titlebar_drag: true,
                ..Default::default()
            };

            let import_error = launch.import_error.take();
            let window = cx
                .open_window(options, |window, cx| {
                    startup_trace::mark("window opened");
                    cx.new(|cx| ui::window_root::WindowRoot::new(window, launch, cx))
                })
                .expect("Failed to open BenCode window");
            startup_trace::mark("open_window returned");
            // The menu bar after the first frame, or soon anyway if the
            // window does not draw (opened hidden).
            let menus_due = std::rc::Rc::new(std::cell::Cell::new(true));
            let install_menus = move |cx: &mut App| {
                if menus_due.replace(false) {
                    app::commands::install_menus(cx);
                    startup_trace::mark("menus installed");
                }
            };
            let after_frame = install_menus.clone();
            let waiting = window.update(cx, |_, window, _| {
                window.on_next_frame(move |_, cx| after_frame(cx));
            });
            if let Err(err) = waiting {
                log::error!("could not wait for the first frame: {err:#}");
            }
            cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                cx.update(install_menus);
            })
            .detach();
            // Nothing to give back in a bench or snapshot run, whose window
            // is never shown (so never active).
            if shown {
                gpu_trim::start(cx);
            }
            // BenCode's state, running agents included, lives in its one
            // window, and macOS keeps the app running when it closes. So the
            // close button takes the window off screen and hides the app, as
            // ⌘H does; ⌘Q quits. Off screen, not only hidden: the floating
            // chat taking the keys never brings it back. With the floating
            // chat open, only this window goes.
            let hide_on_close = window.update(cx, |_, window, cx| {
                window.on_window_should_close(cx, |window, cx| {
                    // Windows has no Dock to bring a hidden window back:
                    // Close is Quit there, with its running-chats question.
                    if cfg!(windows) {
                        window.dispatch_action(Box::new(app::commands::Quit), cx);
                        return false;
                    }
                    ui::native_window::order_out(window, cx);
                    if cx.windows().len() <= 1 {
                        cx.hide();
                    }
                    false
                });
            });
            if let Err(err) = hide_on_close {
                log::error!("could not make the close button hide BenCode: {err:#}");
            }
            // Coming back to BenCode (⌘Tab, the Dock) brings back the window
            // the close button took off screen, as unhiding the app would.
            if shown {
                ui::native_window::on_app_active(cx, move |cx| {
                    let shown = window.update(cx, |_, window, _| {
                        if ui::native_window::is_ordered_out(window) {
                            window.activate_window();
                        }
                    });
                    if let Err(err) = shown {
                        log::debug!("BenCode became active with its window gone: {err:#}");
                    }
                });
            }
            if let Some(err) = import_error {
                let detail = format!(
                    "{err}\n\nNothing will be saved this launch. BenCode will try the import again next time it starts."
                );
                let shown = window.update(cx, |_, window, cx| {
                    // The answer does not matter; the dialog only informs.
                    drop(window.prompt(
                        gpui::PromptLevel::Critical,
                        "BenCode could not import your MonoCode data",
                        Some(&detail),
                        &["OK"],
                        cx,
                    ));
                });
                if let Err(err) = shown {
                    log::error!("could not show the import failure: {err:#}");
                }
            }

            if shown {
                ui::native_window::activate_app(cx);
            }
        });
}

/// Writes to the console the app was started from, if any (`bencode app`
/// typed in a terminal); a launch from Explorer has none and gets none. Pipes
/// an agent or ssh gave the process stay as they are.
#[cfg(windows)]
fn attach_parent_console() {
    use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    // SAFETY: a plain call; failing (no parent console) leaves nothing to undo.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}
