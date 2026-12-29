# Animated cursors in this fork

The `mewstep` branch adds an optional cursor renderer to niri. The default
configuration keeps application and XCursor pointers. A theme consists of a
JSON manifest and a PNG with the same basename. No theme code runs in niri.

## Try a theme

Build this branch following [the niri build instructions](https://github.com/niri-wm/niri/wiki/Building).
For [Mewstep](https://github.com/yebei199/mewstep), clone its repository and
point the cursor block at the checkout, adjusting the path as needed.

```kdl
cursor {
    animation-theme "~/mewstep/theme/kitten.json"
    animation-size 72
}
```

Check the configuration with this build's `niri validate`. The size is the
square's logical width in pixels (1–255). Zero or omission uses the source
tile size. Change the path, replace either file, or set `animation-theme ""`
to restore normal pointers. niri watches all three files. A failed reload
keeps the previous configuration. On initial startup, an unreadable theme
falls back to normal pointers.

The animation replaces visible application cursors, including text and
resize handles. A hidden pointer stays hidden. Tablet input, the lock
screen and the screenshot UI keep their usual cursors. Captures that
include the cursor can include the animation.

## Make a loop

Save this as `blink.json`. Place two 24 × 24 frames side by side in
`blink.png`. Each frame lasts half a second. The hotspot is at the center.

```json
{"version":1,"tile":24,"fps":2,"idle":2,"anchor":[0.5,0.5]}
```

The PNG must expand to 8-bit RGBA and fit the decoder's 64 MiB limit.
Pack square tiles in row-major order without padding. `tile` and `fps`
are positive 8-bit integers. `idle` counts frames. The optional `anchor`
is the hotspot as fractions of width and height, defaulting to the top
left. With `dot: true`, a small dot marks the input position and the
sprite stays inside the output even at an edge.

## Interactive layout

The optional `motion` object selects a fixed movement cycle. See the
[Mewstep manifest](https://github.com/yebei199/mewstep/blob/main/theme/kitten.json)
for a complete example. Counts and delays use ticks at the manifest fps.

| Atlas order | Frames | Trigger |
| --- | ---: | --- |
| idle | idle | Rest after settling |
| sleep | sleep | Loop after relaxing |
| relax | relax | Idle to sleep, played backwards on wake |
| settle | settle | Movement to idle, played backwards on departure |
| press | press | Pointer button down |
| transitions | 2 × angles | Interleaved departure and braking views, indexed outward from rest |
| stride | stride | Movement loop |
| turns | entries × turn | One reversal clip per equally spaced stride entry |

Clips face right. The player mirrors them for leftward movement.
`reach` is the horizontal distance from center to the moving hotspot
as a fraction of tile width (0–0.5). The vertical anchor stays fixed.
`idle_step` and `sleep_step` give ticks per frame. `brake_after` and
`rest_after` count ticks since input. The stride must divide evenly into
entries. A turn needs at least two frames. The angle count may be zero
and cannot exceed half a stride. This format supports simple loops and
this movement cycle. It has no script interpreter or user-defined state graph.
