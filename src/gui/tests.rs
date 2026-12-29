//! Drives the window without showing it.

use super::*;
use egui_kittest::kittest::Queryable;
use egui_kittest::Harness;
use std::time::{Duration, Instant};

fn open(options: AppOptions, theme: egui::Theme) -> Harness<'static, Gui> {
    Harness::builder()
        .with_size([1360.0, 860.0])
        .with_theme(theme)
        .with_max_steps(8)
        .wgpu()
        .build_eframe(move |creation| Gui::new(&creation.egui_ctx, options))
}

fn empty_options(folder: &Path) -> AppOptions {
    let mut options = AppOptions::from_environment(&crate::environment::Environment::default());
    options.home = folder.to_owned();
    options.packs = folder.join("resources");
    options.offline = true;
    options
}

/// Draws until all background work is done.
fn settle(window: &mut Harness<Gui>) {
    let start = Instant::now();
    let mut quiet = 0;
    while quiet < 5 && start.elapsed() < Duration::from_secs(120) {
        std::thread::sleep(Duration::from_millis(40));
        window.step();
        let gui = window.state();
        quiet = if gui.jobs.is_idle() && !gui.tiles.is_busy() { quiet + 1 } else { 0 };
    }
}

fn press(window: &mut Harness<Gui>, at: egui::Pos2) {
    window.hover_at(at);
    window.step();
    window.drag_at(at);
    window.step();
    window.drop_at(at);
    window.step();
}

#[test]
fn starts_with_the_list_of_worlds() {
    let folder = std::env::temp_dir().join(format!("miex-window-{}", std::process::id()));
    std::fs::create_dir_all(folder.join("resources")).unwrap();
    let mut window = open(empty_options(&folder), egui::Theme::Dark);
    settle(&mut window);
    assert!(window.state().world().is_none());
    assert!(window.query_by_label("Browse…").is_some());
    let _ = std::fs::remove_dir_all(&folder);
}

/// Runs the script in `MIEX_UI_SCRIPT` with the options of the environment. For a look at the
/// window: `cargo test --lib window_script -- --ignored`.
#[test]
#[ignore]
fn window_script() {
    let script = std::fs::read_to_string(std::env::var("MIEX_UI_SCRIPT").unwrap()).unwrap();
    let mut options = AppOptions::from_env();
    let mut theme = egui::Theme::Dark;
    let mut lines = script.lines().map(str::trim).filter(|l| !l.is_empty()).peekable();
    while let Some(line) = lines.next_if(|l| l.starts_with("world ") || *l == "light") {
        match line.split_once(' ') {
            Some((_, path)) => options.world = Some(path.into()),
            None => theme = egui::Theme::Light,
        }
    }
    let mut window = open(options, theme);
    settle(&mut window);
    for line in lines {
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        let numbers: Vec<f32> = rest.split(' ').filter_map(|n| n.parse().ok()).collect();
        println!("{line}");
        match command {
            "click" => {
                let found = window.query_all_by_label(rest).next().map(|n| n.rect().center());
                match found {
                    Some(at) => press(&mut window, at),
                    None => println!("  not found"),
                }
            }
            "at" => press(&mut window, egui::pos2(numbers[0], numbers[1])),
            "hover" => window.hover_at(egui::pos2(numbers[0], numbers[1])),
            "drag" => {
                let (from, to) = (egui::pos2(numbers[0], numbers[1]), egui::pos2(numbers[2], numbers[3]));
                window.hover_at(from);
                window.step();
                window.drag_at(from);
                window.step();
                for i in 1..=8 {
                    window.hover_at(from + (to - from) * (i as f32 / 8.0));
                    window.step();
                }
                window.drop_at(to);
                window.step();
            }
            "scroll" => {
                window.hover_at(egui::pos2(numbers[0], numbers[1]));
                window.step();
                window.event(egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, numbers[2]),
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: Modifiers::NONE,
                });
            }
            "type" => window.event(egui::Event::Text(rest.to_owned())),
            "key" => window.key_press(Key::from_name(rest).unwrap()),
            "size" => {
                window.set_size(egui::vec2(numbers[0], numbers[1]));
            }
            "export" => {
                window.state_mut().last_export = Some(rest.into());
                window.step();
                let again = window.get_by_label("Export again").rect().center();
                press(&mut window, again);
            }
            "time" => {
                let start = Instant::now();
                window.run_steps(20);
                println!("  {:?} per frame", start.elapsed() / 20);
            }
            "shot" => {
                settle(&mut window);
                window.render().unwrap().save(rest).unwrap();
            }
            _ => panic!("unknown command {command}"),
        }
        settle(&mut window);
    }
}
