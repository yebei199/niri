use std::time::Duration;

use xshell::Shell;

use super::*;

#[test]
fn two_frames_with_fractional_hotspot_and_alpha() -> anyhow::Result<()> {
    let sh = Shell::new()?;
    let dir = sh.create_temp_dir()?;
    let path = dir.path().join("cursor.json");
    let atlas = path.with_extension("png");
    std::fs::write(
        &path,
        r#"{"version":1,"fps":2,"tile":1,"idle":2,"anchor":[0.25,0.5]}"#,
    )?;
    let mut encoder = png::Encoder::new(File::create(&atlas)?, 2, 1);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&[255, 0, 0, 128, 0, 0, 255, 255])?;
    writer.finish()?;
    let mut config = Config::load_default();
    let mut watched = vec![];
    assert!(load(&config, &mut watched)?.is_none());
    config.cursor.animation_theme = path.display().to_string();
    let theme = load(&config, &mut watched)?.unwrap();
    assert_eq!(watched, [path.clone(), atlas.clone()]);
    let animation = Animation::new(theme, None);
    let now = Instant::now();
    let player = Player::new(animation.theme.layout, now);
    for (ms, expected) in [
        (0, [128, 0, 0, 128]),
        (499, [128, 0, 0, 128]),
        (500, [0, 0, 255, 255]),
        (1000, [128, 0, 0, 128]),
    ] {
        let sample = player.sample(now + Duration::from_millis(ms));
        assert_eq!(sample.anchor, [0.25, 0.5]);
        let mut dst = [0; 4];
        animation.draw(sample.frame, sample.mirror, &mut dst);
        assert_eq!(dst, expected);
    }
    std::fs::write(&path, r#"{"version":1,"fps":2,"tile":1,"idle":3}"#)?;
    assert!(load(&config, &mut vec![]).is_err());
    std::fs::write(&atlas, b"broken")?;
    assert!(load(&config, &mut vec![]).is_err());
    Ok(())
}

#[test]
fn transitions_use_theme_ranges_and_reject_zero_divisors() {
    let mut layout: Layout = serde_json::from_str(
        r#"{
      "version":1,"fps":100,"tile":8,"idle":1,"motion":{
      "sleep":1,"relax":1,"settle":1,"press":2,"stride":4,"turn":2,
      "entries":2,"angles":0,"idle_step":1,"sleep_step":1,"brake_after":2,
      "rest_after":10,"reach":0.25}}"#,
    )
    .unwrap();
    assert_eq!(layout.frames().unwrap(), 14);
    let now = Instant::now();
    let mut player = Player::new(layout, now);
    assert_eq!(player.sample(now).frame, 1);
    player.react(Input::Press, now);
    assert_eq!(player.sample(now).frame, 4);
    assert_eq!(player.sample(now + Duration::from_millis(10)).frame, 5);
    player.react(Input::Move(12.), now + Duration::from_secs(1));
    for tick in 100..150 {
        assert!(player.sample(now + Duration::from_millis(tick * 10)).frame < 14);
    }
    assert_eq!(player.sample(now + Duration::from_secs(100)).frame, 1);
    layout.motion.as_mut().unwrap().entries = 0;
    assert!(layout.frames().is_err());
    layout.motion.as_mut().unwrap().entries = 3;
    assert!(layout.frames().is_err());
    layout.fps = 0;
    assert!(layout.frames().is_err());
}
