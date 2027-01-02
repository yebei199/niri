# The pointer companion

This fork lets another program draw the mouse pointer, and pictures at the text
caret. niri reports what the pointer does and where the caret is, and shows the
pictures it gets back. It knows nothing about themes, so a companion can change
or restart without a new session. There is nothing to configure: while no
companion is connected, niri behaves like upstream. [Mewstep](https://github.com/yebei199/mewstep) is a companion.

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
| `hello` | `protocol`, now 1. `shown`: what a picture can have as `shown`, see below. Without the field, only `pointer` is certain |
| `look` | `visible`: whether niri would show a mouse pointer now. `shape`: the cursor name the application asked for, `custom` for its own surface, or `hidden` |
| `output` | The output under the pointer: `name`, `x`, `y`, `width`, `height`, `scale`, `refresh_us` |
| `motion` | `t`, `x`, `y`, `dx`, `dy`. At most once per round of niri's event loop |
| `button` | `t`, `code` from linux/input-event-codes.h, `down` |
| `scroll` | `t`, `source` (`wheel`, `finger`, `continuous`, `tilt`), `x`, `y` in pixels, `x120`, `y120` in 120ths of a notch. An amount can be null |
| `gesture` | `t`, `kind` (`swipe`, `pinch`, `hold`), `phase` (`begin`, `update`, `end`), then `fingers`, `dx`, `dy`, `scale`, `rotation` or `cancelled` where they apply |
| `frame` | `t`, `next`: when a picture sent now can be on the screen, on the same clock. The answer to a request, see below |
| `typing` | `t`. A key was pressed. niri does not say which |
| `caret` | The text caret: `x`, `y`, `width`, `height` and the `scale` of its output. `null` when it is gone. See below |
| `bye` | `reason`, now always `replaced`: another companion took over, so do not reconnect |

Nothing but `look` is sent while the session is locked, after a last `caret` if
there was one. A companion that leaves 256 KiB unread is disconnected.

## The text caret

`caret` is sent when the caret moves on the screen, at most once per round of
niri's event loop. It follows the window, also through animations. There is no
caret until a companion hears of one, and none when

- no text field is active,
- no part of the caret is on the output, because its window is closed, scrolled
  away or on another workspace,
- the overview or the screenshot UI is open, or the session is locked.

niri knows the caret from what applications tell the input method. Without an
input method such as Fcitx there is never a caret, and with one there is none
before it has shown its first window of the session, usually the candidates.
Applications that do not use text-input-v3 have none. The rectangle is what the
application says. niri does not say what is typed.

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
| `shown` | `pointer` (default): instead of the ordinary pointer. `caret`: while there is a caret, whether or not the pointer is hidden. `always`: until the companion clears or replaces it. A value that `hello` does not list disconnects the companion |

`shown` and `anchor` are independent. A picture at the caret usually has the anchor
`screen`. To follow a caret that moves, send it again with the new position.

`{"clear": {"layer": 2}}` removes one layer and `{"clear": {}}` all of them. The
ordinary pointer returns when no layer with `shown` `pointer` is left. An invalid
message disconnects the companion.

`{"frame": {}}` asks for one `frame` message after the output under the pointer has
been drawn, at most once per refresh. Send it along with a picture to animate
in step with the screen. While no `pointer` picture is visible, the output with
the caret counts instead if there is a `caret` picture, and otherwise the one
with the topmost `always` picture. The request stays pending while neither the
pointer nor any picture is visible.

`pointer` pictures replace every pointer shape an application asks for. They give way
to a hidden pointer, a tablet cursor, the lock screen and the screenshot UI.
Captures that include the pointer include the pictures.

`caret` and `always` pictures give way only to the lock screen and the screenshot
UI. They are below the pointer, whatever draws it and whatever their layer. They are in
captures that draw the pointer into a whole output. Where the pointer is captured
on its own, as in screencasts over PipeWire, they are left out.
