mod app;
mod audio;
mod debug;
mod input;
mod library;
mod renderer;

use std::{
    error::Error,
    ffi::OsString,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use app::{App, MAX_CPU_HZ, MIN_CPU_HZ};
use chip8_engine::CompatibilityProfile;
use input::key_to_chip8;
use library::{RomLibrary, Update};
use renderer::Renderer;
use winit::{
    dpi::LogicalSize,
    event::{ElementState, Event, WindowEvent},
    event_loop::{ControlFlow, EventLoop},
    keyboard::PhysicalKey,
    window::Window,
};

const DEFAULT_PALETTE: [egui::Color32; 16] = [
    egui::Color32::from_rgb(2, 4, 12),
    egui::Color32::from_rgb(51, 255, 186),
    egui::Color32::from_rgb(255, 64, 190),
    egui::Color32::WHITE,
    egui::Color32::from_rgb(49, 128, 255),
    egui::Color32::from_rgb(255, 190, 66),
    egui::Color32::from_rgb(183, 102, 255),
    egui::Color32::from_rgb(90, 235, 255),
    egui::Color32::from_rgb(255, 94, 94),
    egui::Color32::from_rgb(110, 255, 112),
    egui::Color32::from_rgb(255, 142, 58),
    egui::Color32::from_rgb(255, 115, 225),
    egui::Color32::from_rgb(108, 170, 255),
    egui::Color32::from_rgb(255, 230, 92),
    egui::Color32::from_rgb(154, 255, 225),
    egui::Color32::from_rgb(230, 236, 255),
];

struct LibraryView {
    library: RomLibrary,
    open: bool,
}

#[allow(deprecated)] // EventLoop::run is retained until this host adopts winit's ApplicationHandler API.
fn main() -> Result<(), Box<dyn Error>> {
    let (rom_path, debug_mode, profile, mut palette) = parse_args(std::env::args_os().skip(1))?;
    let library_open = rom_path.is_none();
    let rom = rom_path
        .as_ref()
        .map_or_else(|| Ok(vec![0, 0]), std::fs::read)?;
    let title = rom_path.as_ref().map_or_else(
        || "CHIP-8 — Bibliothèque".to_owned(),
        |path| format!("CHIP-8 — {}", path.display()),
    );
    let event_loop = EventLoop::new()?;
    let window = Arc::new(
        event_loop.create_window(
            Window::default_attributes()
                .with_title(title)
                .with_inner_size(if debug_mode {
                    LogicalSize::new(1_280.0, 800.0)
                } else {
                    LogicalSize::new(960.0, 480.0)
                })
                .with_min_inner_size(LogicalSize::new(320.0, 160.0)),
        )?,
    );
    let mut renderer = pollster::block_on(Renderer::new(Arc::clone(&window)))?;
    let egui_ctx = egui::Context::default();
    let mut egui_state = egui_winit::State::new(
        egui_ctx.clone(),
        egui::ViewportId::ROOT,
        window.as_ref(),
        Some(window.scale_factor() as f32),
        None,
        None,
    );
    let mut frame_texture = None;
    let mut settings_open = false;
    // Palette de départ (défaut, ou `--palette`) : chaque jeu repart de
    // celle-ci, pour que la palette d'un jeu ne fuie pas vers le suivant.
    let base_palette = palette;
    let mut presenter = FramePresenter::new();
    let audio_state = audio::shared_state();
    let mut app = App::with_audio_state(rom, debug_mode, profile, Arc::clone(&audio_state))?;
    let mut library_view = LibraryView {
        library: RomLibrary::load(),
        open: library_open,
    };
    let _audio = match audio::AudioOutput::open(audio_state) {
        Ok(output) => Some(output),
        Err(error) => {
            eprintln!("audio disabled: {error}");
            None
        }
    };
    let mut last_frame = Instant::now();

    event_loop.run(move |event, event_loop| {
        event_loop.set_control_flow(ControlFlow::Poll);
        match event {
            Event::WindowEvent { window_id, event } if window_id == window.id() => {
                let egui_response = egui_state.on_window_event(window.as_ref(), &event);
                match event {
                    WindowEvent::CloseRequested => event_loop.exit(),
                    WindowEvent::Resized(size) => renderer.resize(size),
                    WindowEvent::KeyboardInput { event, .. }
                        if should_handle_keyboard_input(
                            library_view.open,
                            egui_response.consumed,
                        ) =>
                    {
                        let pressed = event.state == ElementState::Pressed;
                        if let PhysicalKey::Code(code) = event.physical_key {
                            if pressed && code == winit::keyboard::KeyCode::Escape {
                                event_loop.exit();
                                return;
                            }
                            if pressed && app.handle_command(code) {
                                if app.is_halted() {
                                    event_loop.exit();
                                }
                                return;
                            }
                            if let Some(key) = key_to_chip8(code)
                                && let Err(error) = app.set_mapped_key(code, key, pressed)
                            {
                                eprintln!("input error: {error}");
                                event_loop.exit();
                            }
                        }
                    }
                    WindowEvent::RedrawRequested => {
                        let now = Instant::now();
                        if let Some(Update::LoadedGame { game, bytes }) =
                            library_view.library.receive_updates()
                        {
                            match App::with_audio_state(
                                bytes,
                                debug_mode,
                                game.profile,
                                app.audio_state(),
                            ) {
                                Ok(mut loaded_app) => {
                                    if let Some(cpu_hz) = game.cpu_hz {
                                        loaded_app.set_cpu_hz(cpu_hz);
                                    }
                                    palette = palette_for_game(&base_palette, &game);
                                    app = loaded_app;
                                    window.set_title(&format!("CHIP-8 — {}", game.name));
                                    library_view.open = false;
                                }
                                Err(error) => {
                                    library_view.library.status =
                                        format!("Impossible de charger {} : {error}", game.name)
                                }
                            }
                        }
                        let execution = (!library_view.open)
                            .then(|| app.advance(now.duration_since(last_frame)));
                        match execution.transpose() {
                            Ok(Some(true)) => {
                                event_loop.exit();
                                return;
                            }
                            Ok(Some(false) | None) => {}
                            Err(error) => {
                                eprintln!("emulation error: {error}");
                                event_loop.exit();
                                return;
                            }
                        }
                        last_frame = now;
                        if app.take_frame_dirty() {
                            presenter.note_draw(now);
                        }
                        let upload_frame = presenter.upload_ready(now);
                        let raw_input = egui_state.take_egui_input(window.as_ref());
                        let mut debug_activated = false;
                        let output = egui_ctx.run_ui(raw_input, |ui| {
                            debug_activated = show_interface(
                                ui,
                                &mut app,
                                &mut frame_texture,
                                upload_frame,
                                &mut palette,
                                &mut settings_open,
                                &mut library_view,
                            );
                        });
                        if debug_activated {
                            let _ = window.request_inner_size(LogicalSize::new(1_280.0, 800.0));
                        }
                        if library_view.open {
                            window.set_title("CHIP-8 — Bibliothèque");
                        }
                        egui_state.handle_platform_output(
                            window.as_ref(),
                            output.platform_output.clone(),
                        );
                        let pixels_per_point = egui_ctx.pixels_per_point();
                        let paint_jobs =
                            egui_ctx.tessellate(output.shapes.clone(), pixels_per_point);
                        match renderer.render(output, &paint_jobs, pixels_per_point) {
                            Ok(()) => app.mark_frame_presented(),
                            Err(renderer::RenderError::Lost | renderer::RenderError::Outdated) => {
                                renderer.reconfigure()
                            }
                            Err(
                                renderer::RenderError::Timeout
                                | renderer::RenderError::Occluded
                                | renderer::RenderError::Validation,
                            ) => {}
                        }
                    }
                    _ => {}
                }
            }
            Event::AboutToWait => window.request_redraw(),
            _ => {}
        }
    })?;
    Ok(())
}

fn parse_args(
    mut args: impl Iterator<Item = OsString>,
) -> Result<
    (
        Option<PathBuf>,
        bool,
        CompatibilityProfile,
        [egui::Color32; 16],
    ),
    String,
> {
    let mut rom_path = None;
    let mut debug_mode = false;
    let mut profile = CompatibilityProfile::OriginalChip8;
    let mut palette = DEFAULT_PALETTE;
    while let Some(arg) = args.next() {
        if arg == "--debug-mode" {
            debug_mode = true;
        } else if arg == "--profile" {
            let value = args.next().ok_or_else(|| {
                format!(
                    "--profile requires a value (chip8, chip48, modern, superchip, schip10, schip11, schipc, schip-modern, xochip)\n\n{}",
                    usage()
                )
            })?;
            profile = match value.to_string_lossy().as_ref() {
                "chip8" => CompatibilityProfile::OriginalChip8,
                "chip48" => CompatibilityProfile::Chip48,
                "modern" => CompatibilityProfile::Modern,
                "superchip" => CompatibilityProfile::SuperChip,
                "schip10" => CompatibilityProfile::SuperChip10,
                "schip11" => CompatibilityProfile::SuperChip11,
                "schipc" => CompatibilityProfile::SuperChipCompatibility,
                "schip-modern" => CompatibilityProfile::SuperChipModern,
                "xochip" => CompatibilityProfile::XoChip,
                _ => {
                    return Err(format!(
                        "unknown profile: {}\n\n{}",
                        value.to_string_lossy(),
                        usage()
                    ));
                }
            };
        } else if arg == "--palette" {
            let value = args.next().ok_or_else(|| {
                format!(
                    "--palette requires four #RRGGBB colors separated by commas\n\n{}",
                    usage()
                )
            })?;
            palette = parse_palette(&value)?;
        } else if arg.to_string_lossy().starts_with('-') {
            return Err(format!(
                "unknown option: {}\n\n{}",
                arg.to_string_lossy(),
                usage()
            ));
        } else if rom_path.replace(PathBuf::from(arg)).is_some() {
            return Err(format!("only one ROM can be provided\n\n{}", usage()));
        }
    }
    Ok((rom_path, debug_mode, profile, palette))
}

const fn should_handle_keyboard_input(library_open: bool, egui_consumed: bool) -> bool {
    !library_open || !egui_consumed
}

fn parse_palette(value: &OsString) -> Result<[egui::Color32; 16], String> {
    let value = value.to_string_lossy();
    let colors: Vec<_> = value
        .split(',')
        .map(parse_color)
        .collect::<Result<_, _>>()?;
    let colors: [egui::Color32; 4] = colors.try_into().map_err(|_| {
        format!(
            "--palette requires exactly four #RRGGBB colors, got {value}\n\n{}",
            usage()
        )
    })?;
    let mut palette = DEFAULT_PALETTE;
    palette[..4].copy_from_slice(&colors);
    Ok(palette)
}

fn parse_color(value: &str) -> Result<egui::Color32, String> {
    let Some(hex) = value.strip_prefix('#') else {
        return Err(format!(
            "invalid palette color {value}; expected #RRGGBB\n\n{}",
            usage()
        ));
    };
    if hex.len() != 6 {
        return Err(format!(
            "invalid palette color {value}; expected #RRGGBB\n\n{}",
            usage()
        ));
    }
    let component = |range| {
        u8::from_str_radix(&hex[range], 16).map_err(|_| {
            format!(
                "invalid palette color {value}; expected #RRGGBB\n\n{}",
                usage()
            )
        })
    };
    Ok(egui::Color32::from_rgb(
        component(0..2)?,
        component(2..4)?,
        component(4..6)?,
    ))
}

fn usage() -> &'static str {
    "usage: chip8-native-gui [--debug-mode] [--profile chip8|chip48|modern|superchip|schip10|schip11|schipc|schip-modern|xochip] [--palette #RRGGBB,#RRGGBB,#RRGGBB,#RRGGBB] [rom.ch8]\n\nWithout a ROM, the game library opens. Controls: Space pause, F10 step (debug), F5 restart, F1/F2/F3/F4/F6 compatibility profile, Esc quit."
}

fn show_interface(
    ui: &mut egui::Ui,
    app: &mut App,
    frame_texture: &mut Option<egui::TextureHandle>,
    upload_frame: bool,
    palette: &mut [egui::Color32; 16],
    settings_open: &mut bool,
    library_view: &mut LibraryView,
) -> bool {
    if library_view.open {
        show_library(ui, &mut library_view.library);
        return false;
    }
    let palette_changed = show_settings_window(ui, app, palette, settings_open);
    let image = frame_image(app.framebuffer(), app.display_dimensions(), palette);
    if let Some(texture) = frame_texture
        && texture.size() == image.size
    {
        if texture_needs_update(upload_frame, palette_changed) {
            texture.set(image, egui::TextureOptions::NEAREST);
        }
    } else {
        *frame_texture = Some(ui.ctx().load_texture(
            "chip8-frame",
            image,
            egui::TextureOptions::NEAREST,
        ));
    }
    if app.is_debug_enabled() {
        show_debug_interface(
            ui,
            app,
            frame_texture.as_ref().expect("frame texture initialized"),
            settings_open,
            &mut library_view.open,
        );
        false
    } else {
        let mut debug_activated = false;
        egui::Panel::top("window_options").show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Bibliothèque").clicked() {
                    app.stop_audio();
                    library_view.open = true;
                }
                ui.menu_button("Options", |ui| {
                    if ui.button("Paramètres…").clicked() {
                        *settings_open = true;
                        ui.close();
                    }
                    if ui.button("Activer le mode debug").clicked() {
                        app.enable_debug();
                        debug_activated = true;
                        ui.close();
                    }
                });
            });
        });
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.inner_margin(0.0))
            .show(ui, |ui| {
                show_screen(
                    ui,
                    frame_texture.as_ref().expect("frame texture initialized"),
                    None,
                )
            });
        debug_activated
    }
}

fn show_library(ui: &mut egui::Ui, library: &mut RomLibrary) {
    egui::CentralPanel::default().show(ui, |ui| {
        ui.heading("Bibliothèque de jeux CHIP-8");
        ui.label("Choisissez un jeu : il sera téléchargé puis lancé automatiquement.");
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label("Rechercher");
            ui.text_edit_singleline(&mut library.filter);
            egui::ComboBox::from_label("Architecture")
                .selected_text(profile_filter_label(library.profile_filter))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut library.profile_filter, None, "Toutes");
                    for profile in [
                        CompatibilityProfile::OriginalChip8,
                        CompatibilityProfile::Chip48,
                        CompatibilityProfile::Modern,
                        CompatibilityProfile::SuperChip10,
                        CompatibilityProfile::SuperChip11,
                        CompatibilityProfile::SuperChipCompatibility,
                        CompatibilityProfile::SuperChipModern,
                        CompatibilityProfile::SuperChip,
                        CompatibilityProfile::XoChip,
                    ] {
                        ui.selectable_value(
                            &mut library.profile_filter,
                            Some(profile),
                            profile_filter_label(Some(profile)),
                        );
                    }
                });
        });
        ui.label(&library.status);
        if !library.logs.is_empty() {
            egui::CollapsingHeader::new("Afficher les logs")
                .default_open(false)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .max_height(180.0)
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            for log in &library.logs {
                                ui.monospace(log);
                            }
                        });
                });
        }
        ui.separator();
        let filter = library.filter.to_lowercase();
        let profile_filter = library.profile_filter;
        let games: Vec<_> = library
            .games
            .iter()
            .filter(|game| {
                filter.is_empty()
                    || game.name.to_lowercase().contains(&filter)
                    || game.source.to_lowercase().contains(&filter)
            })
            .filter(|game| profile_filter.is_none_or(|profile| game.profile == profile))
            .cloned()
            .collect();
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for game in games {
                    ui.group(|ui| {
                        let button_label = match game.launch_kind {
                            library::LaunchKind::BinaryRom => game.name.clone(),
                            library::LaunchKind::OctoSource => "Compiler et jouer".into(),
                        };
                        if ui.button(button_label).clicked() {
                            library.launch(game.clone());
                        }
                        ui.small(format!("Source : {}", game.source));
                        if game.launch_kind == library::LaunchKind::OctoSource {
                            ui.colored_label(
                                egui::Color32::YELLOW,
                                "⚠ Compilation Docker requise — Docker doit être installé et démarré.",
                            );
                            ui.small(&game.name);
                        }
                        ui.small(format!(
                            "Architecture : {}",
                            profile_filter_label(Some(game.profile))
                        ));
                    });
                }
            });
    });
}

const fn profile_filter_label(profile: Option<CompatibilityProfile>) -> &'static str {
    match profile {
        None => "Toutes",
        Some(CompatibilityProfile::OriginalChip8) => "CHIP-8",
        Some(CompatibilityProfile::Chip48) => "CHIP-48",
        Some(CompatibilityProfile::Modern) => "Modern",
        Some(CompatibilityProfile::SuperChip10) => "Super-CHIP 1.0",
        Some(CompatibilityProfile::SuperChip11) => "Super-CHIP 1.1",
        Some(CompatibilityProfile::SuperChipCompatibility) => "SCHIPC",
        Some(CompatibilityProfile::SuperChipModern) => "Super-CHIP moderne",
        Some(CompatibilityProfile::SuperChip) => "Super-CHIP",
        Some(CompatibilityProfile::XoChip) => "XO-CHIP",
    }
}

fn show_settings_window(
    ui: &mut egui::Ui,
    app: &mut App,
    palette: &mut [egui::Color32; 16],
    open: &mut bool,
) -> bool {
    let mut palette_changed = false;
    egui::Window::new("Paramètres").open(open).show(ui, |ui| {
        ui.heading("Émulation");
        let mut cpu_hz = app.cpu_hz();
        if ui
            .add(
                egui::DragValue::new(&mut cpu_hz)
                    .range(MIN_CPU_HZ..=MAX_CPU_HZ)
                    .suffix(" cycles/s"),
            )
            .changed()
        {
            app.set_cpu_hz(cpu_hz);
        }
        ui.separator();
        ui.heading("Mémoire");
        ui.label(format!(
            "Mémoire allouée : {} Kio ({} octets)",
            app.memory_size() / 1_024,
            app.memory_size()
        ));
        ui.separator();
        ui.heading("Palette");
        egui::Grid::new("palette_editor")
            .num_columns(2)
            .show(ui, |ui| {
                for (index, color) in palette.iter_mut().enumerate() {
                    ui.label(format!("Couleur {index}"));
                    palette_changed |= ui.color_edit_button_srgba(color).changed();
                    ui.end_row();
                }
            });
    });
    palette_changed
}

const fn texture_needs_update(frame_changed: bool, palette_changed: bool) -> bool {
    frame_changed || palette_changed
}

/// Delay after the last draw before a dirty frame may be uploaded to the
/// GPU texture.
///
/// Alien Inv8sion renders its scene in software, then `display-copy`
/// clears the screen and rebuilds it with 64 sprite draws back to back
/// (a few instructions apart — well under 1 ms at 200 kHz, not ~25 ms:
/// the ~0.5 s of a game frame at 200 kHz is the software rendering into
/// the RAM buffer before the copy). Uploading the live framebuffer after
/// every draw used to show the copy half-finished (blanked screen, tiles
/// missing). The XO-CHIP profile never waits for vblank after a draw, so
/// there is no engine frame boundary to sync to; instead the host only
/// presents a frame once no draw has happened for this long. A finished
/// frame then stays untouched for the rest of the game's ~0.5 s frame at
/// 200 kHz (or ~6 ms of timer wait at 12 MHz), so 5 ms separates "copy in
/// progress" from "frame complete" at every speed this game runs at. This
/// is a heuristic, not a true vblank: a game whose copy draws were spaced
/// more than 5 ms apart would still tear, and the fix does not make
/// 200 kHz fluid — it only hides the half-drawn frames. At 200 kHz the
/// game still runs at ~2 frames/s; full fluidity needs 1-12 MHz.
/// (The presenter was exonerated for the 2026-12-10 black-and-white
/// regression: a headless replay showed the copy draws arrive back to
/// back and the presenter uploading complete copies — the cause was the
/// palette paired with the two-plane `-octo` source, see
/// `ALIEN_INV8SION_SOURCE_URL`.)
const FRAME_SETTLE: Duration = Duration::from_millis(5);

/// Tracks whether a dirty frame is ready to be presented, holding it back
/// while draws are still arriving (see `FRAME_SETTLE`).
struct FramePresenter {
    pending: bool,
    last_draw_at: Option<Instant>,
}

impl FramePresenter {
    fn new() -> Self {
        Self {
            pending: false,
            last_draw_at: None,
        }
    }

    fn note_draw(&mut self, now: Instant) {
        self.pending = true;
        self.last_draw_at = Some(now);
    }

    /// Returns true once, when a pending frame has had no draw for
    /// `FRAME_SETTLE`. Returns false while a frame is still being drawn.
    fn upload_ready(&mut self, now: Instant) -> bool {
        if !self.pending {
            return false;
        }
        let settled = self
            .last_draw_at
            .is_none_or(|at| now.duration_since(at) >= FRAME_SETTLE);
        if settled {
            self.pending = false;
        }
        settled
    }
}

/// Palette to use when launching `game`, starting from the session's base
/// palette. A full 16-colour palette replaces all entries; a four-colour
/// Octo palette replaces only the first four; a game with neither keeps
/// the base palette, so one game's colours never leak into the next.
fn palette_for_game(base: &[egui::Color32; 16], game: &library::Game) -> [egui::Color32; 16] {
    let mut palette = *base;
    if let Some(full_palette) = game.full_palette {
        for (colour, [red, green, blue]) in palette.iter_mut().zip(full_palette) {
            *colour = egui::Color32::from_rgb(red, green, blue);
        }
    } else if let Some(recommended_palette) = game.palette {
        for (colour, [red, green, blue]) in palette.iter_mut().take(4).zip(recommended_palette) {
            *colour = egui::Color32::from_rgb(red, green, blue);
        }
    }
    palette
}

fn frame_image(
    framebuffer: &[u8],
    dimensions: (usize, usize),
    palette: &[egui::Color32; 16],
) -> egui::ColorImage {
    let mut image = egui::ColorImage::new(
        [dimensions.0, dimensions.1],
        vec![palette[0]; dimensions.0 * dimensions.1],
    );
    for (output, input) in image.pixels.iter_mut().zip(framebuffer) {
        *output = palette
            .get(usize::from(*input))
            .copied()
            .unwrap_or(palette[0]);
    }
    image
}

fn show_debug_interface(
    ui: &mut egui::Ui,
    app: &mut App,
    texture: &egui::TextureHandle,
    settings_open: &mut bool,
    library_open: &mut bool,
) {
    let mut toggle_pause = false;
    let mut step = false;
    let mut restart = false;
    let mut profile = None;
    egui::Panel::top("debug_controls").show(ui, |ui| {
        ui.horizontal(|ui| {
            if ui.button("Bibliothèque").clicked() {
                app.stop_audio();
                *library_open = true;
            }
            if ui
                .button(if app.is_paused() {
                    "Reprendre"
                } else {
                    "Pause"
                })
                .clicked()
            {
                toggle_pause = true;
            }
            if ui.button("Pas-à-pas (F10)").clicked() {
                step = true;
            }
            if ui.button("Redémarrer (F5)").clicked() {
                restart = true;
            }
            if ui.button("Paramètres…").clicked() {
                *settings_open = true;
            }
            ui.separator();
            if ui.button("CHIP-8 (F1)").clicked() {
                profile = Some(CompatibilityProfile::OriginalChip8);
            }
            if ui.button("CHIP-48 (F2)").clicked() {
                profile = Some(CompatibilityProfile::Chip48);
            }
            if ui.button("Modern (F3)").clicked() {
                profile = Some(CompatibilityProfile::Modern);
            }
            if ui.button("Super-CHIP (F4)").clicked() {
                profile = Some(CompatibilityProfile::SuperChip);
            }
            if ui.button("XO-CHIP (F6)").clicked() {
                profile = Some(CompatibilityProfile::XoChip);
            }
        });
    });
    egui::Panel::right("debug_metrics")
        .min_size(260.0)
        .show(ui, |ui| {
            ui.heading("Performance");
            ui.label(if app.is_paused() {
                "État : en pause"
            } else {
                "État : exécution"
            });
            let entries: Vec<_> = app.debug().expect("debug enabled").trace().iter().collect();
            let last = entries.last().map(|entry| entry.analysis_time);
            let average = (!entries.is_empty()).then(|| {
                entries
                    .iter()
                    .map(|entry| entry.analysis_time.as_secs_f64())
                    .sum::<f64>()
                    / entries.len() as f64
            });
            let response = entries.last().and_then(|entry| entry.response_time);
            ui.label(format_duration("Analyse", last));
            ui.label(format_duration(
                "Analyse moyenne",
                average.map(std::time::Duration::from_secs_f64),
            ));
            ui.label(format_duration("Réponse", response));
            let key_press = app.debug().expect("debug enabled").last_key_press();
            ui.label(key_press.map_or_else(
                || "Dernière touche : —".into(),
                |key_press| {
                    format!(
                        "Dernière touche : {:?} -> CHIP-8 {:#X}",
                        key_press.physical_key, key_press.chip8_key
                    )
                },
            ));
            ui.separator();
            ui.label("Durée d'analyse (historique)");
            draw_chart(ui, &entries);
            if ui.button("Effacer les breakpoints").clicked() {
                app.debug_mut().expect("debug enabled").clear_breakpoints();
            }
        });
    egui::CentralPanel::default().show(ui, |ui| {
        show_screen(ui, texture, Some(640.0));
        ui.separator();
        ui.heading("Instructions exécutées");
        let mut toggled_breakpoint = None;
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .show(ui, |ui| {
                egui::Grid::new("trace_grid")
                    .striped(true)
                    .min_col_width(72.0)
                    .show(ui, |ui| {
                        ui.label("BP");
                        ui.label("PC");
                        ui.label("Opcode");
                        ui.label("Instruction");
                        ui.label("Analyse");
                        ui.label("Réponse");
                        ui.end_row();
                        let debug = app.debug_mut().expect("debug enabled");
                        for entry in debug.trace().iter() {
                            let mut breakpoint = debug.is_breakpoint(entry.pc);
                            if ui.checkbox(&mut breakpoint, "").changed() {
                                toggled_breakpoint = Some(entry.pc);
                            }
                            ui.monospace(format!("{:#05X}", entry.pc));
                            ui.monospace(format!("{:#06X}", entry.opcode));
                            ui.monospace(&entry.mnemonic);
                            ui.monospace(format!(
                                "{:.2} µs",
                                entry.analysis_time.as_secs_f64() * 1_000_000.0
                            ));
                            ui.monospace(entry.response_time.map_or_else(
                                || "—".into(),
                                |time| format!("{:.2} ms", time.as_secs_f64() * 1_000.0),
                            ));
                            ui.end_row();
                        }
                        if let Some(pc) = toggled_breakpoint {
                            debug.toggle_breakpoint(pc);
                        }
                    });
            });
    });
    if toggle_pause {
        app.toggle_pause();
    }
    if step {
        let _ = app.step_once();
    }
    if restart {
        let _ = app.handle_command(winit::keyboard::KeyCode::F5);
    }
    if let Some(profile) = profile {
        let _ = app.set_profile(profile);
    }
}

fn show_screen(ui: &mut egui::Ui, texture: &egui::TextureHandle, maximum_width: Option<f32>) {
    let width = maximum_width.map_or_else(
        || ui.available_width(),
        |maximum| ui.available_width().min(maximum),
    );
    let [texture_width, texture_height] = texture.size();
    ui.image((
        texture.id(),
        egui::vec2(width, width * texture_height as f32 / texture_width as f32),
    ));
}

fn draw_chart(ui: &mut egui::Ui, entries: &[&debug::TraceEntry]) {
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 120.0),
        egui::Sense::hover(),
    );
    let painter = ui.painter_at(rect);
    painter.rect_stroke(
        rect,
        0.0,
        egui::Stroke::new(1.0, egui::Color32::DARK_GRAY),
        egui::StrokeKind::Inside,
    );
    let maximum = entries
        .iter()
        .map(|entry| entry.analysis_time.as_secs_f32())
        .fold(0.0_f32, f32::max)
        .max(0.000_001);
    for pair in entries.windows(2).enumerate() {
        let (index, values) = pair;
        let x = |position: usize| {
            rect.left() + rect.width() * position as f32 / (entries.len() - 1).max(1) as f32
        };
        let y = |value: f32| rect.bottom() - rect.height() * (value / maximum);
        painter.line_segment(
            [
                egui::pos2(x(index), y(values[0].analysis_time.as_secs_f32())),
                egui::pos2(x(index + 1), y(values[1].analysis_time.as_secs_f32())),
            ],
            egui::Stroke::new(1.5, egui::Color32::LIGHT_GREEN),
        );
    }
}

fn format_duration(label: &str, duration: Option<std::time::Duration>) -> String {
    duration.map_or_else(
        || format!("{label} : —"),
        |value| format!("{label} : {:.2} µs", value.as_secs_f64() * 1_000_000.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_rom_opens_the_library() {
        let (rom, debug, profile, palette) = parse_args(std::iter::empty()).expect("valid args");
        assert_eq!(rom, None);
        assert!(!debug);
        assert_eq!(profile, CompatibilityProfile::OriginalChip8);
        assert_eq!(palette, DEFAULT_PALETTE);
    }

    #[test]
    fn game_input_is_not_blocked_by_egui() {
        assert!(should_handle_keyboard_input(false, true));
        assert!(should_handle_keyboard_input(false, false));
        assert!(should_handle_keyboard_input(true, false));
        assert!(!should_handle_keyboard_input(true, true));
    }

    #[test]
    fn parses_debug_flag_in_any_position() {
        let args = [OsString::from("--debug-mode"), OsString::from("rom.ch8")];
        assert_eq!(
            parse_args(args.into_iter()).expect("valid args"),
            (
                Some(PathBuf::from("rom.ch8")),
                true,
                CompatibilityProfile::OriginalChip8,
                DEFAULT_PALETTE
            )
        );
        let args = [OsString::from("rom.ch8"), OsString::from("--debug-mode")];
        assert_eq!(
            parse_args(args.into_iter()).expect("valid args"),
            (
                Some(PathBuf::from("rom.ch8")),
                true,
                CompatibilityProfile::OriginalChip8,
                DEFAULT_PALETTE
            )
        );
    }

    #[test]
    fn parses_superchip_profile() {
        let args = [
            OsString::from("--profile"),
            OsString::from("superchip"),
            OsString::from("rom.ch8"),
        ];
        assert_eq!(
            parse_args(args.into_iter()).expect("valid args"),
            (
                Some(PathBuf::from("rom.ch8")),
                false,
                CompatibilityProfile::SuperChip,
                DEFAULT_PALETTE
            )
        );
    }

    #[test]
    fn parses_xochip_profile() {
        let args = [
            OsString::from("--profile"),
            OsString::from("xochip"),
            OsString::from("rom.ch8"),
        ];
        assert_eq!(
            parse_args(args.into_iter()).expect("valid args").2,
            CompatibilityProfile::XoChip
        );
    }

    #[test]
    fn parses_four_custom_palette_colours_and_preserves_extended_colours() {
        let args = [
            OsString::from("--palette"),
            OsString::from("#87CEEB,#554422,#456543,#EEEEFF"),
            OsString::from("rom.ch8"),
        ];
        let palette = parse_args(args.into_iter()).expect("valid palette").3;
        assert_eq!(palette[0], egui::Color32::from_rgb(135, 206, 235));
        assert_eq!(palette[1], egui::Color32::from_rgb(85, 68, 34));
        assert_eq!(palette[2], egui::Color32::from_rgb(69, 101, 67));
        assert_eq!(palette[3], egui::Color32::from_rgb(238, 238, 255));
        assert_eq!(palette[4], DEFAULT_PALETTE[4]);
    }

    #[test]
    fn rejects_invalid_palette_arguments() {
        let missing_colour = [
            OsString::from("--palette"),
            OsString::from("#000000,#111111,#222222"),
            OsString::from("rom.ch8"),
        ];
        assert!(parse_args(missing_colour.into_iter()).is_err());

        let invalid_hex = [
            OsString::from("--palette"),
            OsString::from("#000000,#111111,#22222G,#333333"),
            OsString::from("rom.ch8"),
        ];
        assert!(parse_args(invalid_hex.into_iter()).is_err());
    }

    #[test]
    fn framebuffer_pixels_use_visible_debug_colors() {
        let mut framebuffer = vec![0; 64 * 32];
        framebuffer[1] = 1;
        framebuffer[2] = 2;
        framebuffer[3] = 3;
        let image = frame_image(&framebuffer, (64, 32), &DEFAULT_PALETTE);
        assert_eq!(image.pixels[0], egui::Color32::from_rgb(2, 4, 12));
        assert_eq!(image.pixels[1], egui::Color32::from_rgb(51, 255, 186));
        assert_eq!(image.pixels[2], egui::Color32::from_rgb(255, 64, 190));
        assert_eq!(image.pixels[3], egui::Color32::WHITE);
    }

    #[test]
    fn framebuffer_uses_custom_standard_palette_and_keeps_extended_default_colours() {
        let palette = parse_palette(&OsString::from("#010203,#040506,#070809,#0A0B0C"))
            .expect("valid palette");
        let image = frame_image(&[0, 1, 2, 3, 4], (5, 1), &palette);
        assert_eq!(image.pixels[0], egui::Color32::from_rgb(1, 2, 3));
        assert_eq!(image.pixels[1], egui::Color32::from_rgb(4, 5, 6));
        assert_eq!(image.pixels[2], egui::Color32::from_rgb(7, 8, 9));
        assert_eq!(image.pixels[3], egui::Color32::from_rgb(10, 11, 12));
        assert_eq!(image.pixels[4], DEFAULT_PALETTE[4]);
    }

    #[test]
    fn framebuffer_uses_modified_extended_palette_colours() {
        let mut palette = DEFAULT_PALETTE;
        palette[12] = egui::Color32::from_rgb(12, 34, 56);

        let image = frame_image(&[12], (1, 1), &palette);

        assert_eq!(image.pixels[0], egui::Color32::from_rgb(12, 34, 56));
    }

    #[test]
    fn palette_changes_refresh_the_existing_frame_texture() {
        assert!(texture_needs_update(false, true));
        assert!(texture_needs_update(true, false));
        assert!(!texture_needs_update(false, false));
    }

    #[test]
    fn frame_presenter_holds_back_a_frame_while_draws_arrive() {
        let mut presenter = FramePresenter::new();
        let now = Instant::now();
        presenter.note_draw(now);

        assert!(!presenter.upload_ready(now));
        assert!(!presenter.upload_ready(now + Duration::from_millis(1)));
        assert!(!presenter.upload_ready(now + Duration::from_millis(4)));
        assert!(presenter.upload_ready(now + Duration::from_millis(5)));
        // Uploading consumes the pending frame: no second upload.
        assert!(!presenter.upload_ready(now + Duration::from_millis(6)));
    }

    #[test]
    fn frame_presenter_restarts_the_settle_delay_on_each_draw() {
        let mut presenter = FramePresenter::new();
        let now = Instant::now();
        presenter.note_draw(now);
        assert!(!presenter.upload_ready(now + Duration::from_millis(4)));

        // Another draw 4 ms later: the copy is still in progress.
        presenter.note_draw(now + Duration::from_millis(4));
        assert!(!presenter.upload_ready(now + Duration::from_millis(8)));
        assert!(presenter.upload_ready(now + Duration::from_millis(9)));
    }

    #[test]
    fn frame_presenter_uploads_nothing_without_a_draw() {
        let mut presenter = FramePresenter::new();
        assert!(!presenter.upload_ready(Instant::now()));
    }

    fn game_with_palettes(
        palette: Option<library::Palette>,
        full_palette: Option<library::FullPalette>,
    ) -> library::Game {
        library::Game {
            name: "Test".into(),
            source: "test".into(),
            download_url: "https://example.invalid/test.ch8".into(),
            profile: CompatibilityProfile::XoChip,
            palette,
            full_palette,
            launch_kind: library::LaunchKind::BinaryRom,
            cpu_hz: None,
        }
    }

    #[test]
    fn palette_for_game_applies_the_full_silicon8_palette_for_alien() {
        let game = game_with_palettes(None, Some(library::SILICON8_PALETTE));
        let palette = palette_for_game(&DEFAULT_PALETTE, &game);

        assert_eq!(palette[0], egui::Color32::from_rgb(0, 0, 0));
        assert_eq!(palette[1], egui::Color32::WHITE);
        assert_eq!(palette[4], egui::Color32::from_rgb(255, 0, 0));
        assert_eq!(palette[7], egui::Color32::from_rgb(255, 255, 0));
    }

    #[test]
    fn two_plane_frames_render_in_grayscale_with_the_silicon8_palette() {
        // Regression test for the 2026-12-10 black-and-white screenshot:
        // the Silicon8 palette maps indices 0-3 to black, white, light gray
        // and dark gray. A framebuffer that only ever holds those indices —
        // exactly what the two-plane `-octo` build of Alien Inv8sion
        // produces — therefore renders with no colour at all, however
        // complete the frame is. Only indices 4 and above carry colour
        // (red at 4, bordeaux at 8, teal at 15), which is what the
        // four-plane Silicon8 source produces. This test pins that
        // consequence, so a future source/palette mismatch shows up here
        // instead of on a screenshot.
        let game = game_with_palettes(None, Some(library::SILICON8_PALETTE));
        let palette = palette_for_game(&DEFAULT_PALETTE, &game);
        let image = frame_image(&[0, 1, 2, 3], (4, 1), &palette);
        for pixel in &image.pixels {
            assert_eq!(pixel.r(), pixel.g());
            assert_eq!(pixel.g(), pixel.b());
        }
        // ... while a four-plane frame does carry colour.
        let image = frame_image(&[0, 1, 4, 8, 15], (5, 1), &palette);
        assert_eq!(image.pixels[2], egui::Color32::from_rgb(255, 0, 0));
        assert_eq!(image.pixels[3], egui::Color32::from_rgb(128, 0, 0));
        assert_eq!(image.pixels[4], egui::Color32::from_rgb(0, 128, 160));
    }

    #[test]
    fn palette_for_game_keeps_the_base_palette_for_games_without_a_palette() {
        let game = game_with_palettes(None, None);
        let base = [egui::Color32::from_rgb(1, 2, 3); 16];
        assert_eq!(palette_for_game(&base, &game), base);
    }

    #[test]
    fn palette_for_game_applies_a_four_colour_palette_to_the_first_four_entries_only() {
        let game = game_with_palettes(Some([[1, 2, 3], [4, 5, 6], [7, 8, 9], [10, 11, 12]]), None);
        let palette = palette_for_game(&DEFAULT_PALETTE, &game);

        assert_eq!(palette[0], egui::Color32::from_rgb(1, 2, 3));
        assert_eq!(palette[3], egui::Color32::from_rgb(10, 11, 12));
        assert_eq!(palette[4], DEFAULT_PALETTE[4]);
    }

    #[test]
    fn palette_for_game_prefers_the_full_palette_over_the_four_colour_one() {
        let game = game_with_palettes(
            Some([[1, 2, 3], [4, 5, 6], [7, 8, 9], [10, 11, 12]]),
            Some(library::SILICON8_PALETTE),
        );
        let palette = palette_for_game(&DEFAULT_PALETTE, &game);

        assert_eq!(palette[0], egui::Color32::from_rgb(0, 0, 0));
        assert_eq!(palette[1], egui::Color32::WHITE);
    }
}
