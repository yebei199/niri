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

/// A full movement cycle: 120 ticks per second, a 48-tick stride and eight turn entries.
const CYCLE: &str = r#"{
    "version":1,"fps":120,"tile":72,"idle":192,"anchor":[0.76,0.8],"dot":true,"motion":{
    "sleep":96,"relax":104,"settle":64,"press":64,"stride":48,"turn":32,
    "entries":8,"angles":10,"idle_step":2,"sleep_step":4,"brake_after":14,
    "rest_after":378,"reach":0.37}}"#;

fn cycle(now: Instant) -> Player {
    Player::new(serde_json::from_str(CYCLE).unwrap(), now)
}

fn frame(player: &Player, now: Instant) -> usize {
    player.sample(now).frame
}

fn at(start: Instant, ms: u64) -> Instant {
    start + Duration::from_millis(ms)
}

#[test]
fn stride_is_independent_of_motion_event_rate() {
    let t = Instant::now();
    let mut fast = cycle(t);
    let mut slow = fast;
    for ms in 0..=2400 {
        let now = at(t, ms);
        fast.react(Input::Move(-1.), now);
        if ms % 50 == 0 {
            slow.react(Input::Move(-50.), now);
        }
        let (a, b) = (fast.sample(now), slow.sample(now));
        assert_eq!((a.frame, a.mirror), (b.frame, b.mirror), "{ms} ms");
        assert!(fast.repaint_at(now, None) > now);
    }
    assert_eq!(frame(&fast, at(t, 2400)), frame(&fast, at(t, 2000)));
}

#[test]
fn slower_output_does_not_change_the_gait() {
    let t = Instant::now();
    let mut player = cycle(t);
    for n in 0..100 {
        player.react(Input::Move(-5.), at(t, n * 10));
    }
    let mut now = at(t, 1000);
    let initial = frame(&player, now);
    for n in 1..=100 {
        player.react(Input::Move(-1.), now);
        now = player.repaint_at(now, Some(Duration::from_millis(10)));
        assert_eq!(now, at(t, 1000 + 10 * n));
        if n % 40 == 0 {
            assert_eq!(frame(&player, now), initial);
        }
    }
}

#[test]
fn reversal_crosses_the_hotspot_without_jumping() {
    let t = Instant::now();
    let mut player = cycle(t);
    let mut previous: Option<f64> = None;
    let mut sides = vec![];
    for tick in 0..360u64 {
        let now = t + Duration::from_nanos((tick * 1_000_000_000).div_ceil(120));
        if tick < 210 {
            player.react(Input::Move(if tick < 120 { -4. } else { 4. }), now);
        }
        // Distance from the hotspot to the center of the tile, in logical pixels.
        let center = (0.5 - player.sample(now).anchor[0]) * 72.;
        if let Some(previous) = previous {
            assert!((center - previous).abs() < 4., "tick {tick} jumped");
        }
        previous = Some(center);
        let side = center > 0.;
        if sides.last() != Some(&side) {
            sides.push(side);
        }
    }
    assert_eq!(sides, [true, false]);
}

#[test]
fn small_opposite_motion_does_not_turn() {
    let t = Instant::now();
    let mut player = cycle(t);
    for ms in 0..=600 {
        player.react(Input::Move(-1.), at(t, ms));
    }
    player.react(Input::Move(0.4), at(t, 605));
    assert!(player.sample(at(t, 650)).mirror);

    player.react(Input::Move(20.), at(t, 655));
    assert!(player.sample(at(t, 815)).mirror);
    assert!(!player.sample(at(t, 1050)).mirror);
}

#[test]
fn press_plays_to_its_end_and_a_late_timer_lands_in_sleep() {
    let t = Instant::now();
    let mut moved = cycle(t);
    moved.react(Input::Press, t);
    let still = moved;
    moved.react(Input::Move(-9.), at(t, 420));
    assert_eq!(frame(&moved, at(t, 480)), frame(&still, at(t, 480)));
    assert_ne!(frame(&moved, at(t, 560)), frame(&still, at(t, 560)));

    let tomorrow = at(t, 86_400_000);
    assert!((192..288).contains(&frame(&moved, tomorrow)));
    assert!(moved.repaint_at(tomorrow, None) > tomorrow);
}

#[test]
fn waking_while_lying_down_continues_from_the_current_frame() {
    let t = Instant::now();
    let mut player = cycle(t);
    player.react(Input::Press, t);
    let now = at(t, 3400);
    let descending = frame(&player, now);
    assert!((288..392).contains(&descending));
    player.react(Input::Move(-3.), now);
    assert_eq!(frame(&player, now), descending);
    assert!(frame(&player, at(t, 3450)) < descending);
}
