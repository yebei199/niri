//! Data-only animated cursor themes. Texture decoding happens before installing a theme.
mod playback;
#[cfg(test)]
mod tests;

use std::cell::{Cell, RefCell};
use std::fs::File;
use std::io::{BufReader, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{ensure, Context};
use niri_config::Config;
pub(crate) use playback::{Input, Player};
use serde::Deserialize;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::utils::{Rectangle, Transform};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Layout {
    version: u8,
    tile: u8,
    fps: u8,
    idle: u16,
    #[serde(default)]
    anchor: [f64; 2],
    #[serde(default)]
    dot: bool,
    motion: Option<Motion>,
}

// Interactive themes can add a coordinated set of transitions to the basic loop.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Motion {
    sleep: u16,
    relax: u16,
    settle: u16,
    press: u16,
    stride: u16,
    turn: u16,
    entries: u16,
    angles: u16,
    idle_step: u8,
    sleep_step: u8,
    brake_after: u16,
    rest_after: u16,
    reach: f64,
}

impl Layout {
    fn frames(self) -> anyhow::Result<usize> {
        ensure!(self.version == 1, "unsupported cursor theme version");
        ensure!(
            self.tile > 0 && self.fps > 0 && self.idle > 0,
            "empty cursor loop"
        );
        ensure!(
            self.anchor.iter().all(|v| (0.0..=1.0).contains(v)),
            "invalid anchor"
        );
        let Some(m) = self.motion else {
            return Ok(self.idle.into());
        };
        ensure!(
            m.sleep > 0
                && m.relax > 0
                && m.settle > 0
                && m.press > 0
                && m.idle_step > 0
                && m.sleep_step > 0
                && m.brake_after > 0,
            "empty clip"
        );
        ensure!(
            m.entries > 0
                && m.stride > 0
                && m.stride % m.entries == 0
                && m.turn >= 2
                && m.angles <= m.stride / 2,
            "invalid transition layout"
        );
        ensure!((0.0..=0.5).contains(&m.reach), "invalid reach");
        let clips = [
            self.idle, m.sleep, m.relax, m.settle, m.press, m.stride, m.angles, m.angles,
        ];
        let total = clips.into_iter().map(u64::from).sum::<u64>()
            + u64::from(m.turn) * u64::from(m.entries);
        Ok(total.try_into()?)
    }
}

pub struct Theme {
    layout: Layout,
    width: usize,
    pixels: Vec<u8>,
}

fn open(path: &Path) -> anyhow::Result<BufReader<impl Read + std::io::Seek>> {
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    let meta = file.metadata()?;
    ensure!(
        meta.is_file() && meta.len() <= png::Limits::default().bytes as u64,
        "expected a regular cursor file within the PNG decoder budget"
    );
    Ok(BufReader::new(file))
}

pub fn load(config: &Config, watched: &mut Vec<PathBuf>) -> anyhow::Result<Option<Theme>> {
    let name = &config.cursor.animation_theme;
    if name.is_empty() {
        return Ok(None);
    }
    let path = Path::new(name);
    let manifest = crate::utils::expand_home(path)?.unwrap_or_else(|| path.to_owned());
    ensure!(
        manifest.is_absolute() && manifest.extension().is_some_and(|ext| ext == "json"),
        "animation-theme requires an absolute or ~/ path to a .json manifest"
    );
    let atlas = manifest.with_extension("png");
    watched.extend([manifest.clone(), atlas.clone()]);
    let layout: Layout = serde_json::from_reader(open(&manifest)?)
        .with_context(|| format!("reading {}", manifest.display()))?;
    let frames = layout.frames()?;
    let mut decoder = png::Decoder::new(open(&atlas)?);
    decoder.set_transformations(png::Transformations::EXPAND);
    let mut reader = decoder.read_info()?;
    let (width, height) = reader.info().size();
    let (width, height) = (width as usize, height as usize);
    let tile = usize::from(layout.tile);
    let bytes = reader
        .output_buffer_size()
        .context("cursor atlas too large")?;
    ensure!(
        bytes <= png::Limits::default().bytes
            && width % tile == 0
            && height % tile == 0
            && width / tile * (height / tile) == frames,
        "atlas does not match frame layout"
    );
    ensure!(
        reader.output_color_type() == (png::ColorType::Rgba, png::BitDepth::Eight)
            && reader.info().animation_control.is_none(),
        "expected a static RGBA8 atlas"
    );
    let mut pixels = vec![0; bytes];
    let info = reader.next_frame(&mut pixels)?;
    ensure!(info.buffer_size() == bytes, "incomplete frame");
    reader.finish()?;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        for channel in &mut pixel[..3] {
            *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
        }
    }
    Ok(Some(Theme {
        layout,
        width,
        pixels,
    }))
}

pub(crate) struct Animation {
    theme: Theme,
    pub player: Player,
    buffer: RefCell<MemoryRenderBuffer>,
    previous: Cell<Option<(usize, bool)>>,
    pub dot: Option<MemoryRenderBuffer>,
}

impl Animation {
    pub fn new(theme: Theme, previous: Option<Self>) -> Self {
        let player = previous
            .filter(|old| old.theme.layout == theme.layout)
            .map_or_else(
                || Player::new(theme.layout, Instant::now()),
                |old| old.player,
            );
        let tile = i32::from(theme.layout.tile);
        let buffer =
            MemoryRenderBuffer::new(Fourcc::Abgr8888, (tile, tile), 1, Transform::Normal, None);
        let dot = theme.layout.dot.then(|| {
            MemoryRenderBuffer::from_slice(
                &dot(),
                Fourcc::Abgr8888,
                (DOT, DOT),
                1,
                Transform::Normal,
                None,
            )
        });
        Self {
            theme,
            player,
            buffer: RefCell::new(buffer),
            previous: Cell::new(None),
            dot,
        }
    }
    pub fn texture(&self, sample: &playback::Sample) -> MemoryRenderBuffer {
        let key = Some((sample.frame, sample.mirror));
        let mut buffer = self.buffer.borrow_mut();
        if self.previous.get() != key {
            let tile = self.tile();
            buffer
                .render()
                .draw::<_, std::convert::Infallible>(|rgba| {
                    self.draw(sample.frame, sample.mirror, rgba);
                    Ok(vec![Rectangle::from_size((tile, tile).into())])
                })
                .expect("drawing a validated tile is infallible");
            self.previous.set(key);
        }
        buffer.clone()
    }
    pub fn tile(&self) -> i32 {
        self.theme.layout.tile.into()
    }
    fn draw(&self, frame: usize, mirror: bool, dst: &mut [u8]) {
        let tile = self.tile() as usize;
        let width = self.theme.width;
        let cols = width / tile;
        let start = (frame / cols * width + frame % cols) * tile * 4;
        for (row, out) in dst.chunks_exact_mut(tile * 4).enumerate() {
            let offset = start + row * width * 4;
            let src = &self.theme.pixels[offset..offset + tile * 4];
            if mirror {
                for (a, b) in out
                    .as_chunks_mut::<4>()
                    .0
                    .iter_mut()
                    .zip(src.as_chunks::<4>().0.iter().rev())
                {
                    a.copy_from_slice(b);
                }
            } else {
                out.copy_from_slice(src);
            }
        }
    }
}
/// A dark center with a white rim, both centered on the pointer.
pub(crate) const DOT: i32 = 10;
fn dot() -> [u8; (DOT * DOT * 4) as usize] {
    let mut data = [0; (DOT * DOT * 4) as usize];
    for (i, pixel) in data.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (i % DOT as usize) as f64 + 0.5 - f64::from(DOT) / 2.;
        let y = (i / DOT as usize) as f64 + 0.5 - f64::from(DOT) / 2.;
        let d = x.hypot(y);
        let alpha = (5. - d).clamp(0., 1.);
        let white = (d - 2.5).clamp(0., 1.);
        let level = ((20. + 235. * white) * alpha).round() as u8;
        *pixel = [level, level, level, (alpha * 255.).round() as u8];
    }
    data
}
