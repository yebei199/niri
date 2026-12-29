use std::fs::File;

use smithay::backend::renderer::element::Element;
use smithay::input::pointer::CursorImageStatus;
use smithay::utils::{Buffer, Physical, Scale, Size};
use xshell::Shell;

use super::Fixture;
use crate::animated_cursor::{self, Input};
use crate::niri::State;

fn pointer_count(state: &mut State, output: &smithay::output::Output) -> usize {
    let mut count = 0;
    state
        .backend
        .with_primary_renderer(|renderer| {
            state
                .niri
                .render_pointer(renderer, output, &mut |_| count += 1);
        })
        .unwrap();
    count
}

/// The part of the texture that the sprite samples, and the area it covers on screen.
fn sprite_extent(
    state: &mut State,
    output: &smithay::output::Output,
) -> (Size<f64, Buffer>, Size<i32, Physical>) {
    let mut last = None;
    state
        .backend
        .with_primary_renderer(|renderer| {
            state.niri.render_pointer(renderer, output, &mut |elem| {
                last = Some((elem.src().size, elem.geometry(Scale::from(1.)).size));
            });
        })
        .unwrap();
    last.unwrap()
}

#[test]
fn egl_animation_respects_native_visibility_and_output_ownership() -> anyhow::Result<()> {
    let mut f = Fixture::new();
    f.niri_state().backend.headless().add_renderer()?;
    f.add_output(1, (1280, 720));
    f.add_output(2, (1280, 720));
    let first = f.niri_output(1);
    let second = f.niri_output(2);
    let state = f.niri_state();
    let sh = Shell::new()?;
    let dir = sh.create_temp_dir()?;
    let path = dir.path().join("loop.json");
    let mut encoder = png::Encoder::new(File::create(path.with_extension("png"))?, 2, 1);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[255, 0, 0, 255, 0, 0, 255, 255])?;
    writer.finish()?;
    std::fs::write(
        &path,
        r#"{"version":1,"fps":2,"tile":1,"idle":2,"dot":true}"#,
    )?;
    let mut config = niri_config::Config::load_default();
    config.cursor.animation_theme = path.display().to_string();
    state
        .niri
        .install_animation(animated_cursor::load(&config, &mut vec![])?);
    state.niri.react_cursor(Input::Press);
    state.niri.queue_redraw_all();
    state.niri.redraw_queued_outputs(&mut state.backend);
    assert_eq!(pointer_count(state, &first), 2);
    assert_eq!(pointer_count(state, &second), 0);
    // The whole tile is stretched to the configured size.
    for (configured, expected) in [(0, 1), (48, 48)] {
        state.niri.config.borrow_mut().cursor.animation_size = configured;
        let (src, dst) = sprite_extent(state, &first);
        assert_eq!(src, Size::from((1., 1.)));
        assert_eq!(dst, Size::from((expected, expected)));
    }
    state.niri.tablet_cursor_location = Some((5., 5.).into());
    assert_eq!(pointer_count(state, &first), 1);
    state.niri.tablet_cursor_location = None;
    state
        .niri
        .cursor_manager
        .set_cursor_image(CursorImageStatus::Hidden);
    assert_eq!(pointer_count(state, &first), 0);
    state
        .niri
        .cursor_manager
        .set_cursor_image(CursorImageStatus::default_named());
    state.niri.install_animation(None);
    assert_eq!(pointer_count(state, &first), 1);
    Ok(())
}
