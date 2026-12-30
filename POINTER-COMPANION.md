# The pointer companion

This fork lets another program draw the mouse pointer. niri reports what the
pointer does and shows the pictures it gets back. It knows nothing about
themes, so a companion can change or restart without a new session. There
is nothing to configure: while no companion is connected, niri behaves like
upstream. [Mewstep](https://github.com/yebei199/mewstep) is a companion.

Clicks and motion never wait for the companion. niri moves the pictures along
with the pointer itself.

## Connect

Replace the final `.sock` of `$NIRI_SOCKET` with `.companion` and connect
to that Unix socket. The name keeps it apart for tools that look for `niri*.sock`. It has the same access rights as niri's own socket. There
is one companion at a time, and a new connection takes over. Pictures of the
previous companion stay until the new one sends its first, for at most two
seconds. After that the ordinary pointer returns.

## What niri says

Each message is a line of JSON with one key. Skip keys and fields you do not know.
`t` is the monotonic clock in microseconds. Positions are logical pixels in
the global coordinate space.

| Key | Fields |
| --- | --- |
| `hello` | `protocol`, now 1 |
| `look` | `visible`: whether niri would show a mouse pointer now. `shape`: the cursor name the application asked for, `custom` for its own surface, or `hidden` |
| `output` | The output under the pointer: `name`, `x`, `y`, `width`, `height`, `scale`, `refresh_us` |
| `motion` | `t`, `x`, `y`, `dx`, `dy`. At most once per round of niri's event loop |
| `button` | `t`, `code` from linux/input-event-codes.h, `down` |
| `scroll` | `t`, `source` (`wheel`, `finger`, `continuous`, `tilt`), `x`, `y` in pixels, `x120`, `y120` in 120ths of a notch. An amount can be null |
| `gesture` | `t`, `kind` (`swipe`, `pinch`, `hold`), `phase` (`begin`, `update`, `end`), then `fingers`, `dx`, `dy`, `scale`, `rotation` or `cancelled` where they apply |
| `frame` | `t`, `next`: when a picture sent now can be on the screen, on the same clock. The answer to a request, see below |
| `typing` | `t`. A key was pressed. niri does not say which |
| `bye` | `reason`, now always `replaced`: another companion took over, so do not reconnect |

Nothing but `look` is sent while the session is locked. A companion that leaves
256 KiB unread is disconnected.

## What the companion says

Each message is a line of JSON of at most 4 KiB. If it has `bytes`, that many
bytes follow the line. Both sides skip what they do not know.

```json
{"bytes": 14400, "image": {"width": 60, "height": 60, "scale": 2, "x": -15, "y": -15}}
```

| `image` field | Meaning |
| --- | --- |
| `width`, `height` | Size in pixels, up to 2048 a side. The payload is premultiplied RGBA, four bytes per pixel |
| `scale` | Pixels per logical pixel, 1 to 8. Both sides must be multiples of it. Default 1 |
| `x`, `y` | Top left corner in logical pixels, relative to the hotspot or to the screen |
| `anchor` | `pointer` (default) moves with the pointer. `screen` stays at a global position |
| `layer` | 0 (default) to 7. Higher layers cover lower ones. A new picture replaces the one in its layer |

`{"clear": {"layer": 2}}` removes one layer and `{"clear": {}}` all of them. The
ordinary pointer returns when no layer is left. An invalid message disconnects
the companion.

`{"frame": {}}` asks for one `frame` message after the output under the pointer has
been drawn, at most once per refresh. Send it along with a picture to animate
in step with the screen. It stays pending while the pointer is hidden.

Pictures replace every pointer shape an application asks for. They give way
to a hidden pointer, a tablet cursor, the lock screen and the screenshot UI.
Captures that include the pointer include the pictures.
