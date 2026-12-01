# CLAUDE.md

Guidance for Claude Code when working in this repository.

**Prose documentation for humans lives in [`docs/`](docs/README.md), and this file
does not repeat it.** What is here is the other kind: the invariants and the traps
— things that are cheap to break, expensive to notice, and usually invisible on a
screen nobody is standing in front of. Where the *reason* is longer than the rule,
the rule is here and the reason is a link.

| Want | Read |
|---|---|
| What the thing does | [docs/features.md](docs/features.md) |
| How it is put together, module map | [docs/architecture.md](docs/architecture.md) |
| Casting: signaling, auth, quality, audio | [docs/casting.md](docs/casting.md) |
| Building, cross-compiling, shipping, units | [docs/deployment.md](docs/deployment.md) |
| Device quirks and measurements | [docs/raspberry-pi.md](docs/raspberry-pi.md) |
| Symptoms and what they mean | [docs/troubleshooting.md](docs/troubleshooting.md) |
| The HTTP API | [README.md](README.md) |

## Working in this repository

**`web/` is compiled into the binary** via `include_dir!` (`src/web.rs`). After
changing anything under `web/`, rebuild — it is not read from disk, and an
unrebuilt change looks exactly like a change that did not work. **A new file under
`web/` needs `touch src/web.rs` as well**: cargo notices a changed file but not an
added one, so without a Rust change in the same build the new page is simply not
in the binary — and `/new.html` quietly serves the guest page through the
fallback.

`cargo build` is the gate for the Rust side. There is no linting config.

**`pub(super)` on an item declared in a directory module's `mod.rs` one level
below the crate root reaches the whole crate.** `cast`'s parent *is* the crate
root, and `pub(super)` extends to every descendant of it. Private is what confines
an item to the directory, because private already reaches descendant submodules —
so `src/cast/mod.rs` keeps `CastSession`'s fields private and gives up nothing the
single file had. The one direction `pub(super)` is right is a child exposing to
its parent, which is what `src/cast/api.rs` and `src/webhook/api.rs` use it for.

**Stop any locally running instance before the Python suite.** `test_port.py`
needs the default `3443` free to test the fallback, and
`test_browser.py`/`test_overlay.py`/`test_media.py`/`test_webhook.py`/`test_display.py`/`test_castscreens.py`
launch their own Chrome on `9222`+`9223`/`9232`/`9252`+`9253`/`9242`/`9242`+`9243`/`9242`+`9243`.
A dev instance holding those makes them fail in a way that reads exactly like a
code regression — they pass again the moment it is stopped. `test_display.py`,
`test_webhook.py` and `test_castscreens.py` all use `9242`, so no two of the three
may run concurrently.
A stray Chrome on `9222` is worse than none for `test_webhook.py`: the loop
attaches to it and injects `display.connected` and `playback.playlist_empty`
deliveries into receivers that are counting.

`tests/cast/` is stdlib-only Python, wired into no CI. Run it by hand after
touching `cast/`, `tls.rs`, `settings.rs`, `audio.rs`, `webhook/`,
`display.rs`, `playlists.rs`, `accounts/`, `mcp/` or the route table.

**A test about a specific screen must name a non-primary one.** `primary()` is
`displays[0]`, so a case that exercises the first declared screen passes
identically with the real resolution replaced by `state.primary()` — it asserts
nothing about resolving a screen. Five cases shipped that way on the per-display
casting branch, each caught in review and not by the suite.

When testing casting locally, share a single *window* rather than the whole
screen, or the display shows an infinite mirror.

## HTTP: three audiences, two predicates

The most important thing to hold on to when touching routes or middleware. The
table of who reaches what is in
[docs/architecture.md](docs/architecture.md#three-audiences-for-http); these are
the rules that break it:

- **`is_display_path`** is loopback-scoped. The display browser is driven over CDP
  and cannot present credentials, so requiring them there blanks the signage.
- **Every page the display browser loads must be in `is_display_path`** —
  `pdf_viewer.html`, `media_viewer.html`, `empty_playlist.html`. A page missing
  from it works on a device with no credentials and is a `401` on every screen
  the moment basic auth is switched on.
- **`cast::is_cast_public_path`** is exempt **regardless of address**, because the
  guest is by definition not loopback.
- **The cast branch recognises a signed-in person but never requires one.** A
  valid account session *or* single-sign-on cast session attaches a `Caster`
  (a name, no role — deliberately not an `Identity`) — for a write only with this host's
  `Origin`, or another site could claim a screen with a member's cookie; a read
  needs none, because browsers send no `Origin` on a same-origin `GET`. Without
  a cookie the request is a guest exactly as before, and HTTP Basic is ignored
  there. `cast::access` decides per screen and mode, in `authorize_sender` *and*
  in the socket's `present` frame: the page mode reuses the ticket the code check
  claimed in cast mode, so checking only the claim would let a guest show a page
  on a screen kept for accounts.
- **Keep the two separate.** Widening `is_display_path` exposes display-only paths
  to the whole LAN; narrowing the cast list locks guests out.
- Both listeners must be started with
  `into_make_service_with_connect_info::<SocketAddr>()`. The loopback exemption in
  `auth_middleware` reads the peer from `ConnectInfo<SocketAddr>`, and **the
  extractor panics without it** — including on the TLS listener.
- **`/api/displays*`, `/api/playlists*` and `/displays.html` are operator-only**,
  in neither list. The display browser never asks which screen it is — the
  controller drives it — and a guest has no business reading the venue's screens.
- **The site root is the guest page**, not the operator page; `/admin.html` is the
  operator landing page and `/cast.html` 301s to `/`. Moving a page between the
  two sets means moving it between `is_cast_public_path` and authenticated
  routing.
- **Both lists are literal `matches!` strings, which is why the screen a cast
  request is about travels as a body field or a query parameter.** A
  `/api/displays/{name}/cast/…` shape would turn both predicates into pattern
  matching. Path-scope a cast route only when it is in neither list — as
  `DELETE /api/displays/{name}/cast/session` is.

Room audio is the case that sits on both sides at once: `/api/cast/audio` is on
the cast list and checks `caster_only`; `/api/audio` is not, so basic auth
decides. **Do not widen `caster_only` to admit the operator** — that route is
exempt from auth, so it would admit the whole LAN. Both end in
`cast::apply_audio`, which is what keeps them from drifting.
**Accounts sit behind the two exemptions, never in front of them.**
`accounts::middleware::auth_middleware` resolves, in order: the display and cast
exemptions (unchanged), `/login.html` and `POST /api/login`, a session cookie,
HTTP Basic against the accounts, the command-line credential (a built-in admin),
and **open mode only when there is neither an account nor a command-line
credential** — a device run with only the flags had a protected admin and must
not come up open (`test_auth.py` caught exactly that). `accounts::roles::required`
is the one table of which role a route needs, and it **fails closed**: a write it
does not know needs an admin, and a route added without a row fails its matrix
test. A cookie-authenticated write needs an `Origin` of this host.

**An approved proposal is replayed through the application's own router**
(`AppState::router`, set once in `main`), so validation, webhooks and signals are
those of a direct write. Such a request must carry `ConnectInfo<SocketAddr>` — the
extractor panics without it, on this path as on the TLS listener — and a
`ReplayIdentity` *extension*, which the middleware trusts because no client can
send one. Never turn it into a header.

**Loopback is not a way around auth**: the exemption covers `is_display_path`
only, so the admin page asks for credentials even on the device itself.

## MCP and API tokens (`src/mcp/`, `src/accounts/tokens.rs`)

What it is: [docs/features.md](docs/features.md#llm-assistants-mcp). The rules:

- **`/mcp` is not a second API.** `api_request` replays through
  `AppState::router` as the caller, the way an approved proposal is applied, so
  roles, proposals, validation, webhooks and signals are those of a direct
  request. A typed tool per endpoint would be a copy of the route table that
  drifts; the model reads the README's API section instead (`api_reference`,
  `include_str!`, held in place by a test). **Keep that README section the
  truth** — it is now read by a model, not only by people.
- **The replay carries the real peer, not loopback.** `proposals::internal`
  uses `127.0.0.1` because it runs as nobody in particular; a remote caller's
  replay from loopback would pass the `is_display_path` exemption.
- **`ViaToken` travels onto the replay.** A token must not reach its own
  account's credentials (`/api/me/password`, `/api/me/tokens`) — directly or by
  going round through a tool call. The handlers check the extension; case
  `[197]` of `tests/cast/test_mcp.py` covers the detour.
- **A `Bearer` that does not resolve is a `401`, never retried** as Basic or
  open mode: a revoked token on a device whose accounts were all removed must
  not come back as full access.
- **Every token route refuses a token, the admin's `/api/tokens` included.**
  Managing credentials takes a real sign-in; an admin token that could revoke
  or re-time other tokens is the same lock-out, one step removed. Own and
  admin routes share their handlers through `tokens::Scope` (`Own(id)` /
  `All`), so the two cannot drift apart.
- **Tokens are not cached**, unlike Basic (`basic_cache` exists because PBKDF2
  is slow; a token is one SHA-256), so a revocation lands on the next request.
  `last_used_at` is written at most once a minute — the database is on an SD card.
- The guest cast routes and `/api/login`/`logout` are refused by `check_path`:
  the cast routes skip authentication, so through a tool they would run as nobody.
- `/mcp` is merged after the CORS layer, like the webhooks, and checks `Origin`
  (the transport requires it, against DNS rebinding).

## Displays (`src/display.rs`)

The concept and the operator's side:
[docs/features.md](docs/features.md#several-screens); declaring them:
[docs/deployment.md](docs/deployment.md#declaring-the-screens-a-deployment-drives).
The rules:

**Displays are declared, not discovered.** Discovery was prototyped against sway
1.12 and *works* — `swaymsg -t get_outputs`, `[app_id="…"] move container to
output …`, and an unplugged output hands its window on rather than losing it. It
was dropped anyway, because it puts compositor-specific knowledge inside the
controller (`HDMI-A-1` under sway, `HDMI-1` under i3) and takes placement away
from the window manager, which is where this project already puts it. What the
prototype did establish is the thing this design rests on: **`--chromium-class`
becomes the Wayland `app_id`**, which is what lets the window manager tell our
windows apart with no help from us.

**One Chromium per display, not one Chromium with several windows.** Measured:
515 MB PSS for one browser with two windows against 494 MB for two browsers with
one each — Chromium's cost is per renderer, not per browser process. One browser
would also have cost the placement mechanism, because every window of one process
shares an `app_id`, and `Browser.setWindowBounds` does not move a window under
native Wayland: the size takes effect and the position does not.

**`--display` is the identity**, stored against the assignment so it survives a
restart — which is why it cannot be an index. A name reaches a window-manager
config *and* a filesystem path, so it is restricted to `[A-Za-z0-9_-]`.
The CDP port is `<name>:<port>` when given, otherwise `9222 + declaration index`,
counted from the base — so pinning one display's port does not shift another's.

**With no `--display`, behaviour is exactly as before**: one implicit display
named `default`, using `--cdp-url` and the port-derived class and profile. These
run unattended in venues; an upgrade must not move a CDP port.

**Alongside any `--display`, three flags are refused rather than ignored**:
`--chromium-class`, `--chromium-user-data-dir` and a non-default `--cdp-url`. The
declared branch derives all three and never reads them back, so honouring the
command line by silently doing nothing is the exact failure "a flag actually
passed pins that setting" exists to prevent. The `--cdp-url` comparison is whole,
not by port — `http://192.168.1.5:9222` names a different host on the default
port, and a port-only check waves it through to be silently rewritten to
loopback. `--class` inside `--chromium-arg` is refused for a
different reason: Chromium is last-wins for a repeated switch, so it would
collapse every display onto one `app_id`. All of this is **below** the no-display
early return on purpose: with one implicit screen there is nothing to collide
with, and refusing there would turn a working command line into a refusal to boot.

**An unscoped legacy API path refuses with `409` once several displays exist**
(`display::resolve` with `None`), naming the declared screens. It still resolves
to the one display while one is declared, because that is every venue running
today and an upgrade must keep their scripts working. Picking one of several
would be a coin flip a script cannot see.

**A playlist is never deleted with a display**, and the schema enforces it:
`displays.default_playlist_id` is `ON DELETE SET NULL`, so deleting a playlist
unassigns it (and `schedule_windows.playlist_id` is `ON DELETE CASCADE`, so its
windows go with it) and deleting a display cannot reach the playlist at all. The other direction is
the handler's, because no `ON DELETE` would do it: deleting a playlist that still
holds items is a `409` that says how many.

**`settings.rs` pokes every display's `overlay_signal`** — via
`AppState::notify_overlay_changed`, and playlist edits likewise go through
`notify_playlist_changed`. The overlay configuration is global and an edited item
can be in a playlist two screens share, so both have to reach every screen. Same
rule as ever: `notify_one`, never `notify_waiters`.

**Each loop re-resolves its playlist every inner pass**
(`schedule::active_playlist`), so a reassignment lands on the next item; the
`PUT` pokes `playlist_signal` as well so it lands now rather than at the end of a
ten-minute item. An assignment that *changed* restarts at the playlist's
beginning rather than resuming at a `play_order` that means nothing in the new
list.

**A display plays what its timetable resolves, and `schedule::active_playlist`
is the only resolver.** The timetable is the default playlist plus
`schedule_windows` in priority order; the first window matching the device's
local time wins. Both places that decide what plays — the top of the inner pass
and `is_playlist_item_active_now` — go through it; a third reader of
`default_playlist_id` is how a screen starts ignoring its windows. The per-item
`select!` wakes at `schedule::next_boundary`, recomputed on every pass of its
`while` loop so an edited timetable (whose `PUT` pokes `playlist_signal`) never
leaves a stale timer. A boundary switches immediately, like a reassignment.
Windows name the day they *start*; an end at or before the start crosses
midnight; an end of `00:00` is stored as 1440.

**`PUT /api/displays/{name}/schedule` replaces the whole timetable in one
transaction**, checking each playlist in the statement that writes it.
`PUT /api/displays/{name}` takes only `label`, with `deny_unknown_fields`, so a
script still sending the removed `playlist_id` gets a `422` rather than a silent
`200`.

**`displays.assignment_decided` separates "nobody has chosen yet" from "somebody
chose none".** Both are `playlist_id IS NULL`. It is stored rather than inferred
from the insert because the question outlives the process — a fresh install has no
playlist to inherit at startup, so `offer_first_playlist` picks the decision up
when the operator creates the first one — and it is written in the *same*
statement as every assignment, so a power loss cannot leave a screen that will
never be offered a playlist. Inheritance is only for **one** declared display: it
exists to carry an upgrade across, and handing the foyer a playlist made for the
workshop is wrong content, which reads as deliberate, where an idle screen reads
as "configure me".

## The control loop (`src/browser.rs`)

Shape of the three nested loops:
[docs/architecture.md](docs/architecture.md#the-control-loop). **`browser_loop` is
spawned once per declared display and takes its `Arc<Display>`**; everything below
is per screen, and the playlist it reads is the one that display is assigned. The
loop **owns what is on screen**; the API writes state and pokes a signal, and
never navigates.
Any `is_connection_lost` error breaks all the way back to the outer loop and
reconnects; `keep_loaded` tabs are reconciled once per inner pass.

**A lost connection is noticed where the loop waits, not only at its next CDP
call.** The handler task fires a per-connection `lost` notify when it ends, and
the per-item `select!` and `run_override_loop` watch it. Without that, a browser
that died (or was restarted after a freeze) left the screen dead until the item
ended — ten minutes on a long one. Per connection, so a permit left from the
last connection cannot tear down the next.

**A `Page.navigate` that times out with the tab still blank never started.**
Seen on kiosk2 right after connecting to a freshly started browser: every
navigate on that connection hung, while the same command by hand landed in
0.3 s — the long-standing "comes up on `about:blank`" effect. `navigate_page`
then navigates from inside the page (`location.assign`) and, if even that stays
blank, returns an error `is_connection_lost` recognises so the loop reconnects.
Blankness is asked of the page (`location.href`), not `Page::url`, which reads
chromiumoxide's own frame bookkeeping.

**Always `notify_one()`, never `notify_waiters()`** on a `Display`'s notifies
(`skip_signal`, `playlist_signal`, `override_signal`, `overlay_signal` — they live
on `Display`, not on `AppState`). The loop is only parked for part of its cycle —
navigation and readiness waiting can take ten seconds or more — and
`notify_waiters()` drops a notification when nobody is parked, silently losing a
"Play now" click. `notify_one()` stores a permit.

**`POST /api/control/current` writes the resolved display's `pending_jump`, not
its `current_item_id`.** `current_item_id` is loop-owned and overwritten at the
top of every item, so a request writing there is clobbered.

**Never consume `pending_jump` before the target has been found in a freshly
fetched playlist.** The loop *peeks* on `skip_signal`: target in the current
snapshot, jump now; otherwise break out, re-read the playlist, resolve against the
fresh list, and only then clear it. `take()`ing it on the miss path silently
dropped the click and resumed on an unrelated item — that was "Play now plays
something random".

**The snapshot is stale by design.** It is read once per inner-loop pass and
iterated item by item, so it can be a whole item duration old. Anything that must
reflect an edit made *during* the current item has to be re-read, not taken from
it. Two things already depend on this: `pending_jump` above, and
`db::load_item_overlay`.

**An item moves on by its `advance`** (`src/advance.rs`): `Time` runs out on its
own; `Passes` is counted by the page. Three rules:

- **What a pass is follows from the content and is not stored** — a video's
  end, the bottom of anything scrolled, a paged PDF's last page — so no stored
  kind can contradict the content. `advance::check` refuses `Passes` where
  nothing ends, on create *and* when an update changes the scroll mode or the
  asset under it.
- **The runtime stops at the end of the last pass** (`reset(count)` hands it the
  target, before `start_media`, so a counted video stops looping before it
  plays). The loop polls every 500 ms; a runtime that started over would flash
  the top of the page first.
- **Every runtime publishes `globalThis.__advance`, built by
  `__advanceCounter` in `autoscroll.js`**. A viewer that counts for itself (a
  video, the PDF viewer's step mode) installs its own over the scroll one, and
  the scroll runtime installs only when there is none, so its re-evaluation
  after navigation never takes it back. A deliberate hold is progress; only a
  stuck one is not — that is what `--advance-stall-timeout` (default 120 s)
  measures, moving a stuck page on with a `warn!`. A flag, not a setting: fault
  handling, not content. A page that fits the screen counts a pass per
  `max(3 s, top + return delay)`, so a count cannot flash past.

The pass poll does not recompute the timetable boundary: it comes twice a
second, and the boundary is recomputed after every *other* wake of the per-item
`select!`, which is where an edit lands.

## Injected runtimes

Both the scroll runtime and the overlay runtime are registered with
`Page.addScriptToEvaluateOnNewDocument` **and** re-evaluated after navigation.
That is not belt-and-braces: a strict CSP can block the registered copy. Both are
probed rather than assumed — `apply_scroll_settings` checks `!!globalThis.__as`,
`apply_overlay_payload` checks `!!globalThis.__ov`, and both no-op when it is missing.

**The overlay's registration carries its payload** (`globalThis.__ovSeed`), so
the badge is drawn when the next document is created instead of after the
readiness waits — that gap was the blink at every item change. Three rules:

- **Seed before every navigation of the control page**, and on every overlay
  change. `seed_overlay_runtime` skips an unchanged payload, so calling it too
  often is free; calling it too rarely leaves a self-reloading page with a stale
  badge that nothing corrects.
- **Replace the registration, never add beside it.** Each one runs on every
  navigation for the life of the session. `__ov.state().seeds` counts them, and
  case `[48]` of `tests/cast/test_overlay.py` asserts it is 1.
- **The seed applies in the top frame only, and only once a root element
  exists.** The registered script runs in every frame, and on document creation,
  before `<html>`. Case `[48b]` catches a missing top-frame guard.

`keep_loaded` tabs are not seeded: they are brought to front, not navigated, so
their document and its badge persist between showings. The after-navigation
`apply_overlay_payload` stays — it is the CSP fallback.

`web/autoscroll.js` is served over HTTP *and* `include_str!`-ed into the binary
(`scroll_runtime_script()`). Same for `web/overlay.js`. Editing one copy is
editing both; forgetting to rebuild ships neither.

PDFs are the exception: `web/pdf_viewer.html` drives its own scrolling from query
parameters, so `browser.rs` detects it with `is_internal_pdf_viewer_url` and skips
`start_scrolling`/`stop_scrolling`.

**The media viewer holds a video until `__media.start()`.** `browser.rs` calls
`start_media` where the item's clock starts (and in the override loop), because
the readiness waits take seconds and an autoplaying video would have run that
long already — an item as long as its video would show the start again at the
end. Probed like the other runtimes; the page starts itself after 20 s so an
undriven page is never a still frame. An upload's `duration` field applies to
the file parts after it, so the upload page sends one — empty if need be —
before every file.

**A page that shows a connection code sets `globalThis.__ovSuspend` *before*
calling `__ov.suspend()`, and the runtime seeds itself from that flag.** This is
load-bearing, not defensive: a pairing code arrives on the socket within a second
of the page loading, while the controller injects the runtime only after its
readiness waits — so a page that could only call the method would be covered by
the very overlay it asked to move.

### pdf.js

`web/pdf.min.js` and `web/pdf.worker.min.js` are vendored (v3.11.174) and served
from the same origin. **Never point `workerSrc` at a CDN** — the device is often
offline, and the operator page would work while the display silently failed.

## The overlay (`web/overlay.js`)

What it does and why it looks the way it does:
[docs/features.md](docs/features.md#overlay). The two sources are
`settings.overlay_config` (global) and `playlist_items.overlay_config` (the item),
and they are **additive**: the runtime takes a list of layers, global first.
Each box sits in a **region** on the 24×24 grid (`OverlayRegion {x,y,w,h}`, the
same grid the layout widgets use) — it replaced the fixed corners. **The box
fills its region**: the host frame is sized to the region (`regionFrameCss`) and
the `.box` is `width/height: 100%` of it, so what the operator draws in the
editor is what stands on the screen (WYSIWYG). **How the content is sized is the
`fit` field.** `manual` keeps the historical behaviour — font size is
`size × regionScale` (`regionScale` is `min(w,h)/4`, so the default region's short
edge 4 draws `size`/`qr_size` as before, a bigger region larger, a smaller one
smaller), with `padding`/`gap`/`icon_max`/`align` set by hand (em, so they scale
with the font). `auto` measures the rendered content and scales a `.fitwrap` with
`transform: scale()` so it fills the box to `fill` percent — re-measured on a
`ResizeObserver`, on image load, and on each clock tick (its width changes); it
ignores `padding` (the fill percentage is the margin) and is always centred. Either
way `overflow: hidden` keeps it in the drawn rectangle. `margin` and `max_width` are
gone — the region names the place. `plain` (no box) drops the background and padding
but the box still fills the region. Layers naming the same region share one box and
the first of them decides how it looks, so the style is not per layer. An item that
names **no** region (`region: None`) joins the global box. The corner→region
migration is one table (`OverlayRegion::PRESETS`), mirrored by
`web/layout-editor.js`'s `OVERLAY_PRESETS` (its preset buttons); keep the two in
step.

**The global overlay can be pinned to some screens** (`Overlay::screens`): empty is
every screen (the default, venue-wide), a non-empty list only the named displays.
`overlay_payload` drops the global layer for a screen not on the list; an item's own
overlay is not scoped here, because it already shows only where its playlist item
plays. A name matching no declared screen is inert, not an error.

**An item overlay is additive by default but can replace the global one**
(`ItemOverlay::override_global`): a drawing override makes `overlay_payload` leave
the global layer off that screen for as long as the item shows. Because an override
stands alone, an item now carries **its own sizing and fit** (`fit`/`fill`/`size`/
`qr_size`/`padding`/`gap`/`icon_max`/`align`) and the **full content set** the
global overlay has (`show_clock`/`show_seconds`/`show_date`, `qr_source`) — so it
can stand in for it completely; the admin/playlist "Globales übernehmen" button just
copies the global config into the item's fields, which works because the two share
field names. The item's **box background still comes from the global overlay**, so
the house box keeps one look. Item sizing/fit matter only when the item draws a box
of its own (its own region, or an override); in a shared box the global layer is
first and decides the style. **The clamps and the QR (text/cast) resolution are
shared, not duplicated:** `clamp_overlay_style` / `sanitize_fit`/`_align`/
`_qr_source` and the `resolve_qr` closure in `overlay_payload` run for the global
overlay and the item alike, so the two cannot drift.

**In a *shared* box, `ItemOverlay::color` recolours the box rather than the
layer** (in the item's own box, or an override, it is simply that box's text
colour). One bright page in a dark playlist makes the *global* overlay's white
clock unreadable, so a recolour reaching only the item's own text would miss the
thing that prompted it. Resolved entirely in
`settings::overlay_payload`, which stamps the colour onto the first layer of the
target box — `overlay.js` needs no notion of it, and style resolution stays in
one place. Three rules hold it together:

- **`draws()` and `recolours()` are separate predicates.** A colour with no text
  or QR beside it is valid — a bright page often wants a readable house clock
  and no badge — and must not push an empty layer. `matters()` is the pair, and
  it is what the two storage sites filter on: an item overlay is SQL `null`
  unless it would draw *or* recolour.
- **A colour-only item recolours the global box whatever region it names.** With
  nothing drawn it has no box of its own, so its `region` is meaningless and
  honouring it would be a stored setting that silently does nothing.
- **In a shared box only the hue is negotiable.** `color_alpha`, the background
  and the sizes are the first (global) layer's there — an item's own sizing takes
  effect only in a box of its own. An unparseable colour falls back to inherit,
  like an off-grid region.

The global QR has a **source**, not just a text: `qr_source` is `text` (use
`qr_text`) or `cast` (resolve the guest URL when drawing). With casting switched
off the `cast` source draws nothing — advertising a way to share a screen that
refuses every sender is worse than silence. The admin UI's third choice `keiner`
is **not a server-side value**; it clears `qr_text` with source `text`.

The code-level rules:

**There is no CDP command that draws over a page.** An overlay is always DOM in
the target document, which is what the five defences are for — remove one and the
failure is silent:

- **Shadow DOM plus `all: initial`**, or the target page's CSS decides how the
  notice looks and a stray `div { display: none }` makes it vanish.
- **The rules travel as a constructable stylesheet** (`new CSSStyleSheet()` +
  `shadow.adoptedStyleSheets`), never a `<style>` element. **A shadow root is not
  a CSP boundary.** A nonce-based `style-src` with no `'unsafe-inline'` — what
  Next.js sends by default — drops an appended `<style>` while leaving the
  element in the DOM: `styleEl.sheet` is `null`, the text is still on screen and
  every rule is gone, so the badge reads as unstyled on that one playlist item
  and nowhere else. CSP governs style elements and style attributes, not the
  object model, so CSSOM gets through. `host.style.cssText` in `ensureHost` is
  CSSOM for the same reason and was never affected — which is why the box stayed
  put while its contents lost everything. Covered by case [46a] of
  `tests/cast/test_overlay.py`, which asserts the *computed* style: the `<style>`
  node was present the whole time the bug existed.
- **The top layer, via `popover="manual"`.** A fullscreen element covers every
  z-index there is. `manual` and not `auto`: an auto popover closes on the next
  Escape or outside click, and this one is not the page's to dismiss. The
  `z-index` in the host style is only the fallback for a browser without popover
  support.
- **A `MutationObserver` that re-attaches it**, because SPAs replace whole
  subtrees.
- **Nothing is fetched.** Chromium's Local Network Access refuses a request to
  `127.0.0.1` from any origin that is not itself loopback, and a kiosk has nobody
  to click the prompt. Measured on Chrome 151 from `https://example.com`: `fetch`
  gives `TypeError`, an `<img>` gives `EncodingError`.

So the QR travels as a **module matrix** (`qr_modules`, one `0`/`1` string per
row, `cast::qr_matrix`) and is drawn as inline SVG, which also survives an
`img-src` CSP that would refuse even a `data:` URI. An image is the one thing the
overlay cannot draw itself, so it travels as a `data:` URI capped at
`OVERLAY_IMAGE_MAX_BYTES` (512 KB); `check_overlay_image` refuses an oversized or
non-image asset when it is *picked*, so the API and the payload builder cannot
disagree.

**The test for this must serve its foreign page from the machine's LAN address,
not `127.0.0.1`.** Loopback-to-loopback is not gated, so a foreign page on
`127.0.0.1` passes while a real display fails. That blind spot is how the first
version shipped a QR that only worked after a permission click.

**`GET /api/overlay` is the primary display's.** It resolves the item on screen
through `state.primary()` and is not display-scoped, so with several screens
declared the admin preview shows whatever the *first* one is showing. The overlay
configuration itself is global, so only that one line of the preview is affected —
do not "fix" it by widening `overlay_payload`.

`settings::overlay_payload` is the **only** place that builds the runtime's
configuration. The admin preview fetches `/api/overlay` and runs the display's own
runtime against the identical payload rather than rebuilding the badge in the
page — two renderings of the same settings drift, and then somebody hunts a
display bug that is really a UI bug.

`Display::overlay_signal` is what makes an edit land on the item *already* on
screen — poked for **every** screen through `AppState::notify_overlay_changed`,
because the global overlay is the building's and an edited item can be on any
screen showing its playlist. `PUT /api/playlist/{id}` pokes it too, because the
item being edited may be the one showing. **All three places the loop can park
must handle it**: the
per-item `select!` (which recomputes the remaining time rather than restarting it,
so an overlay edit cannot extend an item), the idle-screen wait, and
`run_override_loop` — a cast or a pinned page can stand for hours, which is
exactly when a notice matters, and re-applying touches nothing else so a live
`RTCPeerConnection` survives it.

The cast-related conditions: the switch is `hide_during_cast`, and the
cast-sourced QR is dropped independently of it. **The test is
`CastSession::is_active()`, not "a sender is connected"** — during the grace
period after a sender's socket drops the cast page is still on screen, and an
overlay blinking back for those seconds would look like a fault.

Content is **always centred** in its region — an invisible fixed frame at the
region rectangle does the centring, and the box is `position: static` inside it.
The frame lives on the host element (inline CSSOM in `ensureHost`, so a CSP never
touches it); the box's own look travels on the constructable stylesheet, which is
the CSP-sensitive part. **Deliberately no alignment control** — a region already
places the box, and a separate alignment would be one more thing to get wrong.
The one place this matters for testing: `test_overlay.py [46a]` now asserts the
*host* is `position: fixed` and the box got `display: flex` from the adopted
sheet, not that the box itself is `fixed`.

Storage rules: the box style is structured (`background_color` +
`background_alpha`, `color` + `color_alpha`, a `plain` flag), not a CSS string,
because the browser drops an invalid declaration without a word. `background_css`
survives as an escape hatch and `sanitize_css_value` keeps it a *value* — no `;`,
braces, quotes or `@`, 200 characters. `Overlay::migrate_legacy_style` converts
old configurations on load — a stored `rgba(...)`, `#rrggbb` or `#rrggbbaa`
becomes colour plus alpha, an unparseable value becomes `background_css` rather
than being thrown away, and the former whole-box `opacity` folds into the
background alpha. Both legacy fields are `skip_serializing`, so they leave the API
on the first write-back.

An enabled overlay with nothing in it is a `400`. Out-of-range numbers are
**clamped rather than rejected** and an off-grid region is pulled inside the grid
(`OverlayRegion::sanitized`) — the alternative is an error message on a screen
nobody is standing in front of.

## Casting (`src/cast/`, `src/tls.rs`)

The subsystem in full: [docs/casting.md](docs/casting.md). The controller relays
opaque `{sdp}` / `{ice}` blobs and **never parses WebRTC payloads** — not parsing
them means it cannot break them.

**A cast is an override.** Starting one pins that screen's `override_item` to
`http://127.0.0.1:<port>/cast_display.html?screen=<name>`.
`browser.rs` needed no changes for this, because two things there already do the
right thing and both are load-bearing:

- `run_override_loop` skips a notification whose override is unchanged. Without
  that guard a redundant `notify_one()` re-navigates the page and tears down the
  live `RTCPeerConnection` mid-cast.
- The per-item `select!` watches `override_signal`, so a cast interrupts the
  current item instead of waiting out its duration.

On teardown the previous override is restored **only if the one on screen is still
ours**. An operator who set a different override during the cast made a newer
decision.

### Casting across screens

One session per declared screen, living on `Display`. What a guest sees and why:
[docs/casting.md](docs/casting.md#which-screen-a-cast-lands-on). The rules:

- **`display::resolve` is the only resolver, and every handler calls it once.**
  Resolve at the top, pass the `Arc<Display>` down, and never resolve again
  further in: one request reading one session and writing another is invisible
  until two screens are busy at the same time.
- **`attempts` deliberately stays on `AppState`.** Per screen the code lockout
  multiplies by the number of screens and hands an attacker N tries at a
  four-character code instead of one. Everything that describes *one guest's*
  session moved; that counter describes an address.
- **Splitting a guarded resource per display is exactly when a read-then-write
  over what stays shared becomes a race.** It happened twice here. The lockout
  check was separated from its increment — measured at 87 of 200 concurrent wrong
  codes evaluated against a bound of 5 — and `claim_audio` read the owner in one
  acquisition and wrote it in a second, so two screens could both win. Both were
  invisible to sequential tests, which passed on either side of the fix. The test
  that catches this shape is N concurrent callers asserting a bound, on a
  multi-worker runtime.
- **A sender's screen comes from its ticket, never from a query string.** The
  socket finds whichever session holds a live reservation for that exact ticket
  — with `codes_match`, not `==`, because this scan runs *before* the
  constant-time comparison and would otherwise leak the ticket a character at a
  time. A ticket held by no session is refused before any session is touched:
  falling back to the primary would answer with *its* busy state, which says
  nothing about this ticket. Only the display role, which is loopback-only,
  passes `?screen=`.
- **One room, one owner.** `AppState::audio_owner` is claimed by the first cast
  to change something and released on teardown **only if this screen is still the
  recorded owner** — otherwise an unrelated teardown erases somebody else's
  claim. A guest may never take it from a guest; `/api/audio` is the operator's
  door and never goes through `claim_audio`. It is a leaf lock: nothing else is
  held while it is held, which is what keeps it out of the
  settings → cast_attempts → cast → override_item order.
- **The owner is validated against `is_active()` on read**, and the reachable
  trigger is *not* "a cast that died" — every such path already clears it. It is
  a screen undeclared from the config, or a page-mode guest who claimed the audio
  the moment its socket registered and disconnected before `activate_display`
  ever ran, leaving `holding_override` false so `deactivate_display` no-ops.
- **`cast_enabled` off ends every session**, looping the displays;
  `DELETE /api/displays/{name}/cast/session` ends one. The switches
  (`cast_enabled`, the auth mode, guest pages) are the venue's and stay global.
  **Below them, each screen says who may use it per mode**
  (`displays.cast_access`/`page_access`: `anyone`, `account`, `off`) and can only
  narrow what the venue allows (`Access::effective`). Setting a screen's mode to
  `off` ends that screen's session of that mode (`cast::running_mode`); `account`
  does not end a running guest's, who was allowed when they started. The
  account that claimed is carried from the `Reservation` onto the session
  (`CastSession::user`), which is what `cast.started`/`guest_page.shown` and the
  operator list name.
- **`cast_qr_target` is read in three places and must stay that way**:
  `settings::overlay_payload` for the overlay QR, `cast_state` for the address a
  screen prints while idle, `cast::url::cast_qr` (`/api/cast/qr.svg`) for the
  picture drawn beside it. A fourth reader is how the panel and the badge start
  disagreeing.

### The managed certificate (`src/managed_cert.rs`)

What it is and why: [docs/casting.md](docs/casting.md#a-real-certificate-for-a-private-address).
The rules:

- **`cast::sender_url` is the only place that answers "what are guests told".**
  It branches on `AppState::managed_cert`. `main` logs the startup banner through
  it too — a second copy of that resolution drifts, and then the first line an
  operator reads disagrees with the QR code.
- **The name is recomputed, never stored.** `tls::managed_name()` follows the
  machine's current address, so a DHCP move renames the device and needs no new
  certificate — the wildcard already covers it. Caching the name would strand it.
- **A managed certificate skips `subject_alt_names`/`generate`/the `.sans`
  sidecar entirely.** Its SANs are not ours to choose, and running the
  regeneration check against them would throw the certificate away on every
  start.
- **`Bundle::covers` is checked before use**, on the fetched *and* the cached
  copy. Serving a certificate for the wrong name is worse than falling back: the
  browser warning is scarier and nothing says why.
- **A wildcard covers exactly one label.** That is why the address is encoded as
  one — `dashed_label` refuses an IPv4-mapped IPv6, which would render with dots.
- **Never fail hard.** No address, no network, a bad response: fall back to
  self-signed. Casting must not keep the signage from booting.
- **…and never fall back for good.** A kiosk boots before DHCP hands out an
  address, so the startup decision is usually "no address". `main` therefore
  hands a device that wanted a managed certificate and did not get one to
  `managed_cert::spawn_upgrade`, which waits for an address, swaps the
  certificate in with `reload_from_pem` and only *then* sets
  `AppState::managed_cert` — an `AtomicBool`, false → true only — so the name
  guests are told never runs ahead of the certificate covering it. It pokes
  every screen afterwards, or the QR and the printed address stay on the bare
  IP. Native cast follows the same rule: `native_cast::supervise` retries on its
  own thread, and casttarget's mDNS responder is led by a watcher that waits
  for an IPv4 address and re-announces when it changes, instead of failing the
  whole receiver with `keine IPv4-Adresse fuer mDNS`.
- Renewal uses `RustlsConfig::reload_from_pem`, not a restart — a restart
  navigates the display browser, and a failed swap must leave the old
  certificate serving.
- **Not `reqwest`**: its `rustls` feature hard-wires `aws-lc-rs`, which needs a C
  toolchain the armv7 `cross` image does not have. hyper + `tokio-rustls` +
  `webpki-roots` is the combination that cross-compiles. Verify with `cross
  build` before assuming any new HTTP dependency is free.
- The Python harness passes `--managed-cert off` by default. Without that every
  unrelated test in `tests/cast/` would need the network and a private address.

**`AppState::cast_tls_port` is the port actually bound — build the guest URL from
it, never from `args.cast_tls_port`.** With no flag the listener prefers 443 and
falls back to 3443, so the bound port is even less predictable than before;
`authority()` drops `:443` from the URL, which is the entire reason for
preferring it. The socket is bound in `main` before
`AppState` exists, so a clash is a startup error rather than casting silently
dead.

**Plain HTTP is loopback-only** (`--http-listen`). Do **not** be tempted to serve
the display over HTTPS to drop that listener: the self-signed certificate makes
Chromium show an interstitial, `--ignore-certificate-errors` weakens the whole
browser, and the scoped `--ignore-certificate-errors-spki-list` breaks every time
the certificate is regenerated — which happens on a DHCP move, producing a
blackout nobody would connect to the certificate.

Both listeners serve the **same** `Router` and the same `AppState`, so sender and
display land in one signaling registry and the sender never fetches cross-origin.
Splitting them is what forced the mixed-content `/api/override` proxy in the
picklecast setup this replaces.

The idle screen reads **`/api/cast/state`, not `/api/cast/info`**, because only
the loopback endpoint carries the code. The same split holds for a live pairing
code: `state` carries it with its remaining seconds, `info` never does.

The timers are named constants: `RESERVATION_TTL` for a claim that has not
streamed yet, `PAIRING_TTL` for a minted pairing code.

`--public-url` is resolved by `src/tls.rs`, and whatever name comes out **must be
appended to the certificate SANs** in `main.rs`, or guests get a name mismatch on
top of the unknown-issuer warning. `src/mdns.rs` publishes a `.local` name that is
not this machine's hostname by supervising `avahi-publish`; holding the record for
the lifetime of a child process is deliberate, so it disappears when the
controller stops and costs no D-Bus dependency.

The certificate is regenerated when the recorded SAN list stops matching the
machine's addresses (sidecar `<cert>.sans`). The file holds the private key and is
written `0600`.

`rustls` is pinned to the `ring` backend, not the default `aws-lc-rs`, which needs
a C toolchain the armv7 `cross` image does not have. The same reasoning keeps
`libpulse-binding` out of `src/audio.rs`.

### Guest pages

A guest may put a web page on the display instead of casting, when
`guest_pages_enabled` says so. Why and what it costs:
[docs/casting.md](docs/casting.md#a-guest-showing-a-page). The rules:

- **The claim carries the mode** (`cast` or `page`), not the socket.
  `register_peer` activates the display the moment a sender's socket arrives —
  deliberately, so a sender whose socket fails never interrupts the playlist —
  and a page-mode sender must not pin `cast_display.html` on its way to the
  guest's URL. **`watch_display_arrival` must not run for a page** either: there
  is no display peer coming, and it would tear the page down on its deadline.
- **`authorize_sender` gates on the capability the mode asks for**, never on
  `cast_enabled` alone. The two switches are independent, and a device too weak
  for WebRTC can still render a page.
- `activate_display`/`deactivate_display` take what they install. The
  still-ours check on teardown compares against `session.showing`, not against
  the cast page.
- **Credentials in a URL reach the browser and nothing else** — a guest's or a
  playlist item's. Everything that logs or displays one goes through
  `guest_page::redact`, which drops the userinfo *and* masks the value of every
  query or fragment parameter whose name looks like a secret (`_password=***`).
  The second half exists because checkmk's kiosk login carries its password in
  the query and the loop logged every item URL at `info`: it sat in the prod
  journal in plain text. **Every log line in `browser.rs` that prints a URL goes
  through `redact_str`**, and a logged diagnostic blob goes through
  `redact_urls_in` — the scroll runtime repeats the page address in every entry
  of its buffer. Case `[109]` of `tests/cast/test_media.py` reads the real log
  back. The query is rewritten piece by piece, never reparsed, so everything else
  in the URL stays byte for byte. Refusing credentials outright would be theatre
  and would break the internal-dashboard case that allowing LAN targets exists
  for.
- The grace period follows what is showing: `PAGE_GRACE`, not `SENDER_GRACE`.
  The keepalive is a protocol-level ping, so backgrounding a tab does not end a
  session; discarding it does.
- `is_active()` covers a page as well as a cast, which is what makes
  `hide_during_cast` and the cast-QR drop apply to both. Do not narrow it.
- The Python harness passes `--managed-cert off` and `--guest-pages off` by
  default, so unrelated tests need neither the network nor this feature.

### Display limits

`cast_display.html` measures `min(MAX_TEXTURE_SIZE, longest panel edge ×
devicePixelRatio)` and sends `{"type":"limits","max_edge":N}` on every socket
connect. A frame above the GPU's texture limit decodes perfectly and then
composites as *nothing* — a black rectangle while `getStats()` reports frames
decoded and zero dropped. Three rules:

- **The display measures, the server only relays.** `cast.rs` stores the number,
  hands it to the sender in `welcome`, and pushes `display_limits` if the sender
  was already connected; the sender constrains capture up front and calls
  `applyConstraints` when a limit arrives later. The server clamps to a sane range
  and **refuses a `limits` frame from a sender**, which would otherwise be
  uncapping its own stream.
- **The last known limit outlives the session** (`CastSession::display_limits` is
  not cleared on teardown). It is a property of the hardware, and the sender
  captures before its socket exists, so on a first-ever cast the limit can only
  arrive after the picker has already handed over a stream. Same reason it is in
  `/api/cast/info`'s `screens[].max_edge`: with a session per screen there is no
  single limit left to report, and the guest chooses before any socket exists.
- **The panel edge is in there too**, not just the texture limit.

Why the receiver falls behind rather than failing, and the codec lever left
alone: [docs/casting.md](docs/casting.md#quality-who-decides-what) and
[docs/raspberry-pi.md](docs/raspberry-pi.md).

### Taken and not taken from picklecast

Taken: the `ontrack` guard (it fires once per track, and the second `play()`
aborts the first with `AbortError` — a naive catch then re-mutes a stream that was
playing fine), and unmuted-first playback with a muted fallback.

Deliberately **not** taken, so do not add them back: p2pt/WebTorrent trackers, the
tracker-vs-local transport probe, the YouTube iframe remote control, the
`--webhook` callback, and the `/api/override` proxy.

`src/webhook/` is not that callback returning. Picklecast's was glue between two
processes — picklecast telling the controller a cast had started so it could flip
an override — and it is dead because both sides live in one binary and the
override is now a function call. This is the same shape pointed the other way:
the controller telling a *third party*, re-introducing no second process and
putting nothing on the display path that waits.

## Webhooks (`src/webhook/`)

What they are and what an operator sees:
[docs/features.md](docs/features.md#webhooks). The credential question:
[docs/deployment.md](docs/deployment.md#a-webhook-target-may-hold-somebody-elses-secret).
The rules:

**The envelope names the screen**: `display` sits beside `device`, which is why
`fire` takes the display name as its first argument and every emit site has to
pass the screen the event is about — `browser.rs` its own loop's display,
`cast/` the screen whose session it resolved. It is in the envelope rather than
in one event's `data` because every event is about a particular screen, and it
is additive, so a target configured before several displays existed keeps working.
`api::catalogue()`'s `envelope` array carries it, so the admin page's chips offer
it without being told.

**`Dispatcher::fire` is synchronous, infallible, and returns `()`.** `browser.rs`
calls it from inside the control loop, so a version that could block, await or
error would put a stranger's HTTP server in the path of what is on the screen. It
builds the payload, spawns, and returns. Keep all three properties: an `async fn`
or a `Result` here would be an `.await` or a `?` at a call site that owns the
display.

**Past `MAX_INFLIGHT` an event is dropped, not queued.** `try_acquire_owned`
failing logs a `warn!` and skips that target. The alternative is unbounded
`spawn` on a Pi, and `playback.item_changed` against a receiver that has begun to
hang is exactly the shape that parks thousands of tasks holding sockets. Dropping
is honest — the contract is already one attempt and no retry.

**The permit is bound as the *first* statement of the delivery task**
(`let _permit = permit;`). `let _ = permit;` at the end does **not** work: a
wildcard `let` is not a read, so under Rust 2021 disjoint capture the async block
never captures the permit at all. It drops at the end of the loop iteration,
before the future is first polled, and the whole bound goes silently inert —
which shipped once and was found only by a reviewer reading the capture rules.
Nothing may be inserted above it.

**Redirects are refused, never followed.** Following one would send the target's
`Authorization` header to a host the operator never configured, chosen by whoever
controls the receiver. A `3xx` *with* a `Location` is reported as
`Outcome::Redirect` so the operator can fix the row; one without has nowhere to
send anyone and is just a status.

**Every URL reaching an event goes through `guest_page::redact`** — the emit site
does it, never the dispatcher, which is why `Event` takes `String` and not `Url`.
`browser.rs::redact_str` is the wrapper for a URL that is only ever a string, and
`playback.item_changed` redacts `title` as well as `url`, because a URL item's
title *is* its URL.

**Header *values* are templates too**, so `validate` compile-checks them exactly
like the body — otherwise a value that cannot compile saves with a `200` and then
fails on every delivery. The header *name* is never templated, but it is checked
with the same `HeaderName::from_bytes` hyper uses at send time, so the operator
gets a readable message instead of a dispatch log nobody is watching.
`content-length` is set last and is not overridable: a target naming it would
otherwise put two conflicting ones on the wire, which is the request-smuggling
shape if a proxy sits in between.

**A template is bounded three times, and the three are not interchangeable.**
`api::MAX_TEMPLATE_BYTES` (16 KB) is about the *stored row* — it keeps a
pathological request from growing the `webhooks` table on a device whose SD card
is the component that dies. `RENDER_FUEL` and `MAX_RENDER_BYTES` are about the
*device*: 78 bytes of nested `for` loops over `range` pass the row cap
comfortably and rendered 10 MB in 493 ms before fuel was turned on, with 10 GB
one digit away. Fuel bounds the work, the byte cap bounds the output, and one
cheap instruction can still emit megabytes — so removing either is not covered by
the other two. Fuel is also the *only* bound on how long a render runs: `render`
is synchronous, so no `tokio::time::timeout` around it could ever fire.

**Those three do not bound interpreter memory, and nothing here does.** A value
materialised and never written is invisible to both: fuel counts instructions and
the cap counts bytes *written*, so eight `{% set v = "x" * 100000000 %}` lines —
244 bytes, a few dozen fuel, four bytes of output — peak at 861 MB, measured,
which is an OOM on a 740 MB device with no swap. minijinja's own ceiling on a
repeated string is 100 MB, so this is bounded only by how many times an operator
repeats the trick. It takes a deliberately hostile template rather than a mistake,
and the control is the same one the rest of the operator API relies on — configure
basic auth (see
[docs/deployment.md](docs/deployment.md#a-webhook-target-may-hold-somebody-elses-secret)).
Do not read the three caps above as a complete account of what a template can
cost.

**`| tojson` is the rule for every field, not just the strings.** A bare boolean
renders Jinja2-style as `True`, which is invalid JSON, and a number that happens
to render correctly is exactly the "happens to" that drifts. The server publishes
`field_prefix` and `placeholder_suffix` from `/api/webhooks/events` so the admin
page *composes* a placeholder from the server's rule rather than reimplementing
it. Autoescape is off (HTML escaping turns `&` into `&amp;` inside a JSON string)
and undefined is lenient (a template written for one event is routinely
subscribed to another, and a missing title must not silence a
display-disconnected notice).

**`api::catalogue()` is the only source of event names and fields for the UI.** A
page offering placeholders the server does not send is the overlay-preview
mistake in a new place. `test` is deliberately absent from it: `envelope()` sets
that key only when it is true, so a `{{ test }}` chip would look right in the test
send and render empty on every delivery that mattered.

**`cast.started` is emitted where the sender registers, not where the display is
pinned.** `start_pairing` pins the cast page to show the code, so an emit inside
`activate_display` would announce a cast when a *code* appeared — and then stay
silent for the real cast, because `activate_display` early-returns once it
already holds the override. `CastSession::cast_announced` keeps it to one per
cast across a sender reconnect, and gates `cast.ended` so an unused code emits no
end without a beginning. `override.set` stays in `activate_display`, because
pinning the display is exactly what happened there.

**`playback.playlist_empty` is edge-triggered** by `announced_empty`, because the
idle branch re-runs every five seconds and would otherwise be a notification
every five seconds for as long as the playlist stays empty. `display.connected`
fires once per successful CDP attach — after the runtimes are installed, so a
connection that still bails out to the top of the outer loop is not announced —
and `display.disconnected` is gated on `connected_before`, so a controller that
never got a browser does not report losing one.

**`display.connected`/`disconnected` report the CDP connection, not that
anything is being painted** — a Pi 3 whose V3D GPU wedged showed one frame for
thirteen hours while CDP answered every request. **Painting is what
`display.frozen`/`recovered` report** (`src/freeze.rs`), and the rules there:

- **The signal is the overlay runtime's `requestAnimationFrame` counter**
  (`__ovFrames`, top frame only), sampled every 5 s by a watcher task per
  screen from the page `browser_loop` publishes as `Display::screen_page`. A
  static dashboard still ticks; a hung compositor stops it. Measured on kiosk2
  with Xorg stopped: 4 frames in 5 s while `evaluate` still answered, and after
  ~15 s `evaluate` itself hangs.
- **An unanswered sample is no progress, not "unknown".** Treating it as
  unknown detected the freeze only when Xorg came back — and then restarted a
  screen that was already recovering. The first unanswered sample after a page
  change starts the clock. *No page or no runtime* is no evidence, ever.
- **Only a browser the controller launched is restarted** (`browser_pid` is
  `Some`), by `chromium::supervise` on `browser_restart`, and not again within
  30 minutes (`BRAKE`) — a panel switched off by DPMS must not become a restart
  loop. A page change keeps the frozen state, so a restarted browser's page
  painting again *is* the recovery that gets reported.
- It cannot see a panel that is off or a cable that is out: the compositor
  still paints.

The screenshot endpoint (`src/screenshot.rs`) captures the same published page
on request, cached 10 s, with a 5 s timeout — a capture hangs on a frozen
screen, and then the last picture is served with its age. It sends
`Page.captureScreenshot` directly: `Page::screenshot` *activates* the target
first, which racing the loop's own page switch would bring an old tab back.
**No `clip`/`scale`**: a scaled capture flashes the real screen white for
~200 ms while the page sees nothing (no `resize`, same size) — measured on
kiosk2, three scaled captures three flashes, three plain ones none — and the
operator pages poll it every 10 s per screen.

**The routes are operator-only.** Not in `is_display_path` (which would open them
to the whole LAN), not in `cast::is_cast_public_path` (which would open them to
every guest): a target's headers are where an API token lives.

**No global switch and no CLI flag**, unlike `--managed-cert` and
`--guest-pages`. A fresh database has no rows, so nothing is delivered and
nothing needs switching off — which is also why the Python harness needed no new
default.

Targets are read fresh on every event and never cached: an operator who disables
one expects the *next* event to respect it, and it is a table with single-digit
rows.

## Single sign-on (`src/oidc/`)

What it is: [docs/features.md](docs/features.md#single-sign-on); registering the
device at a provider: [docs/deployment.md](docs/deployment.md#single-sign-on-with-openid-connect).
The rules:

- **Not `reqwest`**, for the reason `managed_cert.rs` gives; `oidc::http` is
  hyper + tokio-rustls, and ID tokens are verified on `ring` directly
  (`oidc::jwt`). A JWT crate is one more dependency to prove against the armv7
  cross build. A key that names its `alg` verifies only that algorithm; `none`
  and anything but RS256/ES256/HS256 are refused.
- **Accounts are linked by `(issuer, subject)` in `user_identities`, never by
  name.** A provider account called `admin` must not become the local one; a
  taken name gets `-sso`. An SSO account's `password_hash` is `''`, which
  `verify_hash` refuses — `users` is not rebuilt to make the column nullable,
  because `sessions` and `changesets` hold foreign keys into it.
- **The role follows the groups at every sign-in**, and no mapped group
  disables the account and ends its sessions. Removal is only learned at a
  sign-in; there is no back-channel logout.
- **A cast-only sign-in creates no account.** It is a row in `cast_sessions`
  under its own cookie `mcc_cast`, and only the middleware's cast branch reads
  it — as a `Caster`. The ordinary `resolve` never sees that table or cookie,
  so no role check anywhere can be handed a cast session by mistake.
- **The callback answers with a page that navigates itself, never a `302`.**
  The session cookie is `SameSite=Strict`, and a redirect chain that began on
  the provider's site does not carry it to the next request — the sign-in would
  land on the login page again. The `mcc_oidc` binding cookie is `Lax` for the
  same reason in the other direction: the callback itself is that cross-site
  navigation. A `state` is single use and must match that cookie.
- **`start` first moves the browser to the canonical address**, the one in the
  redirect URI (`oidc::config::redirect_uri`, built from `cast::sender_url` and
  nowhere else). Starting on another name puts the binding cookie and the
  session cookie on two different hosts.
- **Local passwords off never touches the command-line credential**, over Basic
  — it is the way back when the provider is unreachable. Switching them off is
  refused without a configured provider and an enabled SSO admin, and clears
  `basic_cache`.
- The Python harness's provider signs **HS256**, because the suite is
  stdlib-only; RS256/ES256 are covered in Rust against fixtures made by
  `scripts/oidc-fixtures.sh`. `--public-url 127.0.0.1` makes the canonical
  address one the harness can reach.

## Layouts (`src/layout.rs`, `src/frames.rs`)

A playlist item can be a **layout**: widgets on a fixed 24×24 grid
(`playlist_items.layout`, JSON, `COALESCE`d to `'null'`). Shown as
`layout.html?item=<id>` — a display path — which builds a CSS grid of iframes
from `/api/layout/<id>`. The rules:

- **An item is exactly one of url / asset / layout / builtin.** The add/update
  handlers count sources and refuse anything but one; a layout replaces a layout
  only, never a URL or asset item and back. `advance` for a layout is time-only
  (*passes* has no meaning across widgets). `check()` refuses a widget outside
  the grid, a zero size, an overlap, an empty layout or more than 12.
- **`Layout::sanitized` is called before every store**, in `add_to_playlist` and
  `update_playlist_item`, so a **built-in widget inside a layout** gets the same
  caps as a standalone built-in (`Builtin::sanitized`) — the store sites must not
  bind `payload.layout` raw. It also drops a `background` that is not a hex
  colour. `Layout::background` is the colour behind and between the widgets,
  returned by `widgets_for_display` and applied by `layout.html` (black when
  unset).
- **Framed dashboards are unlocked by `src/frames.rs`, on its own raw CDP
  connection** (tokio-tungstenite, flattened sessions) — not chromiumoxide,
  which exposes neither the browser target stream nor per-frame sessions, and
  because interception must never sit in the path of the control loop's
  commands. It runs per display, reconnecting forever.
- **Only frames under a layout page are touched.** Interception attaches to
  layout-page targets (`Target.setDiscoverTargets`), enables `Fetch` on their
  sessions and auto-attaches their children. A layout page's own main frame is
  never touched (`continueRequest`); its child frames are.
- **A `Host` header on the `/json/version` GET must carry the port**, or Chrome
  builds a `webSocketDebuggerUrl` without one and the connect is refused
  (measured — cost an hour once).
- **Framing headers are removed by replacing the response**
  (`getResponseBody` + `fulfillRequest`): `continueResponse` with new headers
  alone does **not** lift the block (measured). `X-Frame-Options` goes;
  `content-security-policy` keeps everything but its `frame-ancestors`.
- **A login cookie blocked for SameSite is re-set as partitioned
  `SameSite=None`** (`Storage.setCookies`, `partitionKey.topLevelSite` = the
  layout page's loopback site). `Fetch` never shows `Set-Cookie`, so the cookie
  is taken from `Network.responseReceivedExtraInfo` and set before the (often
  redirect) response is released. **The partition is load-bearing**: without it
  another page in the browser — a guest's — would ride the dashboard's session
  (measured). Collected globally by (name, domain), not per request, because a
  reload splits a navigation across ids that would not match. Third-party
  cookies are allowed in the profile (`chromium::write_preferences`), or the
  browser drops the cookie outright.
- **The layout page is reloaded once on first attach**, so iframes already
  loading when the unlocker connected pass through the interception. A brief
  flash, only the first time a layout shows after a controller start.
- **Scroll per widget** rides the existing `__asApply` message protocol:
  `layout.html` posts each widget's settings to its iframe; a same-origin frame
  it drives directly, a cross-site one gets `autoscroll.js` from `frames.rs`
  (injected on its `Page.loadEventFired`) and hears the postMessage. Note:
  cross-*origin* but same-*site* (a different port on the same host) is neither
  — no OOPIF for `frames.rs`, no DOM access for the page — so scroll there is
  unsupported; real dashboards are cross-site.
- **`keep_loaded` keeps the whole layout page and every widget frame.** No
  per-widget `keep_loaded`: a frame belongs to one page.
- Each cross-site widget is its own renderer process; a kept layout holds them
  permanently. No limit — the docs say what it costs.
- **A plain-HTTP dashboard on another host cannot keep a login in a widget**:
  `SameSite=None` needs `Secure`, and a Secure cookie is accepted only for
  `localhost` or over HTTPS. Real dashboards are HTTPS.
- The lab this came from is `tests/cast/test_layouts.py` case `[184]`, kept so a
  Chromium change to any measured behaviour fails loudly.

## Built-in widgets (`src/builtin.rs`, `web/widget.html`)

Content the controller renders itself — a **clock**, a **banner** (headline that
fills the cell, or wrapped body text), a **QR**, a **countdown**. Usable two ways,
both resolving through the same code:

- a **layout widget** source (`layout::Source::Builtin`, a third kind beside
  `Url`/`Asset`), and
- a **standalone playlist item** (`playlist_items.builtin`, JSON, `COALESCE`'d).
  An item is exactly one of url / asset / layout / builtin; the handlers count
  sources and the like-for-like rule refuses turning one kind into another.
  `advance` for a builtin is **time-only** (`Passes` is refused, as for a layout).

The rules:

- **`builtin::resolve` is the only resolver.** It encodes a self-contained
  payload into `http://127.0.0.1:<port>/widget.html?c=<base64url json>`, adding the
  fields only the server has: the QR module matrix (`cast::qr_matrix`), the
  resolved guest URL (`cast::sender_url`) for a `cast`-source QR, and the locale.
  These are the **same sources the overlay uses**, so nothing drifts. Both
  `layout::widgets_for_display` and `browser::playlist_target_url` call it.
- **`web/widget.html` fetches nothing and needs no defences.** It is our own page
  on the loopback origin, so — unlike the overlay injected into foreign pages — it
  needs no shadow DOM / popover / CSSOM tricks, and no `frames.rs` unlock (that is
  only for cross-site dashboards). It decodes `c`, renders the kind, fills the
  cell, and ticks client-side for the clock and countdown. It is in
  `is_display_path` (the loopback display loads it with no credentials).
- **`Builtin::sanitized` caps the free text** (banner 500, QR text 500, labels
  100) so a widget URL cannot grow without bound. Unparseable values fall back on
  the page, never error — a screen has nobody in front of it.
- `web/widget.html` and `web/builtin-editor.js` are compiled in via `include_dir`;
  editing needs a rebuild, and both were new files, so they needed `touch
  src/web.rs`. `builtin-editor.js` is the one config editor, reused by the layout
  widget picker (`layout-editor.js`) and the playlist item kind (`playlist.html`).
- The lab is `tests/cast/test_builtin.py`.

## Settings (`src/settings.rs`)

**Read settings from `state.settings`, never from `state.args`** — the args are
the input to resolution, not the answer.

**A flag actually passed pins that setting** (`409` naming the flag, control
rendered locked). This is why the CLI-settable `Args` fields are `Option<T>` with
no clap default: `None` has to mean "not given", not "given the default". It is
also the recovery path for a forgotten operator password — see
[docs/deployment.md](docs/deployment.md#runtime-settings-versus-flags).

`--disable-cast` is the deployment-level kill switch and additionally decides
whether the HTTPS listener binds at all, so it cannot be undone without a restart.
`cast_enabled` is the operator-level one, and turning it off ends a running cast
on **every** screen, looping the displays — the switch is the venue's, not one
panel's.

**`AppState::basic_cache` must be cleared whenever any account changes**, or an
old password keeps working. It maps a verified `Authorization` header to its
identity; it exists because PBKDF2 is deliberately slow and the admin page polls
every two seconds. The command-line credential is compared in memory and never
written.

A code-auth misconfiguration (mode `code`, empty code) logs an error and refuses
every sender but does **not** stop the process. Casting must never keep the
signage from booting.

## The display browser (`src/chromium.rs`)

The controller starts Chromium itself unless something is already listening on the
CDP port. It **deliberately does not kill the browser when the controller stops** —
a deploy or a crash should not blank the screen, and the next start reattaches.

The "translate this page?" bubble is not suppressible by any command-line flag and
has no CDP command. The fix is `chromium::write_preferences`, which sets
`intl.accept_languages` from `--browser-language` and `translate.enabled` to false
before **every** launch — every launch, because the profile directory is wiped on
boot. **The keys are merged into any existing `Preferences` rather than replacing
the file**, so window bounds and zoom levels are not thrown away. Full account,
including the three flags that look like they should work and do not:
[docs/raspberry-pi.md](docs/raspberry-pi.md#the-translate-this-page-bubble).

**Downloads are refused browser-wide.** `Browser.setDownloadBehavior` with
`deny`, sent once per CDP connection in `browser_loop` beside the certificate
decision. A URL need not be a page: anything served as an attachment would
otherwise write a file, and enough of those fill an SD card and take the
database, the certificate and the uploads with it. **Unconditional on purpose** —
a guard against resource exhaustion must not depend on a setting, and a signage
display never wanted a download. `eventsEnabled` is on so
`Browser.downloadWillBegin` can tell a guest their link was a file rather than
leaving them in front of a screen that did not change. Covered by case [12] of
`tests/cast/test_browser.py`, which is the only Python test with a real browser.

### Invalid TLS certificates are accepted, on purpose

`browser_loop` connects with `ignore_https_errors: true`. Signage points at
internal dashboards on self-signed certificates, and whoever adds a playlist URL
is the one judging it trustworthy.

**Do not try to make this per playlist item.** It was attempted and measured:
`Security.setIgnoreCertificateErrors` sent to the adopted control page has no
effect at all — the page still ends on `chrome-error://chromewebdata/`. Only the
handler's setting takes, applied while its `NetworkManager` initialises each
target, i.e. once per connection. Two traps found on the way:

- **Do not send `Security.enable` first.** It switches Chromium into override
  mode, where a certificate error becomes a `Security.certificateError` event and
  the load blocks until someone answers `handleCertificateError`. Nobody does, so
  the interstitial stays up and the flag looks inert.
- Flipping the handler setting at runtime needs a reconnect *and* a page that is
  not already on the target URL, or `navigate_page` takes its same-document branch
  and reloads without re-running the certificate decision.

`examples/certtest.rs` reproduces it: a URL plus a mode (`none`, `explicit`,
`adopt`, `adopt-explicit`, `wait`).

## Database

**Schema lives only in `src/db.rs::run_migrations`**, which is idempotent:
`CREATE TABLE IF NOT EXISTS` plus a `pragma_table_info` probe before each
`ALTER TABLE ADD COLUMN`. Add new columns the same way. `main.rs` must not create
tables — a partial duplicate there caused schema drift.

`playlists`, `displays`, `schedule_windows` and `playlist_items.playlist_id`
arrived through exactly that path (and `displays.playlist_id` was renamed
`default_playlist_id` in place, with `ALTER TABLE … RENAME COLUMN`), plus **one** backfill: only when there are no playlists at all and
items exist without one, a playlist named `Standard` takes them. Gated that way
because a database that already has playlists and a stray item without one is not
an upgrade — sweeping it into a new `Standard` would be the migration inventing a
decision. Filling the `displays` table is *not* schema and is not here: it depends
on what the command line declared, which is `display::register`, called from
`main.rs` after the migration and before any loop reads an assignment.

`playlist_items.duration` was replaced by `advance` (JSON, `COALESCE`d on
read) in **one transaction** that adds the column, backfills it with the loop's
old fallback (item, else asset, else 10 s) and drops `duration` — a failure there
is a startup error, because every read selects `advance`. `assets.duration` stays,
as a video's measured length; nothing plays by it.

`PRAGMA foreign_keys` is enabled per connection via `SqliteConnectOptions`. It is
off by default in SQLite, which made `ON DELETE CASCADE` a no-op and left orphaned
playlist rows behind.

**`COALESCE` the JSON columns on every read path.** A real SQL `NULL` fails to
decode, which fails the whole query, and both call sites swallow the error into an
empty playlist — so one bad row blanks the screen. This is also why
`overlay_config` defaults to the JSON string `'null'` rather than SQL `NULL`.

## API

The endpoint list is in [README.md](README.md#api-overview). The traps behind it:

- **`PUT /api/playlist/{id}` changes a source only like for like** — a URL item
  takes a new `url`, an asset item a new `asset_id`. The opposite is a `400`: a
  kind change would need the other column cleared in the same write, and
  `playlist_target_url` picks one column over the other silently, so a
  half-changed row plays the wrong thing with no error anywhere. `asset_id` is
  checked against `assets` first; a dangling id yields a `NULL` `local_path` from
  the loop's `LEFT JOIN` and a blank screen.
- **A move (`playlist_id`) stands alone and appends.** It is a different axis
  from the source, so like-for-like has nothing to say about it — but the rest of
  the handler is field-by-field writes with swallowed errors while the move is a
  transaction over two playlists, so a combined request could answer one status
  for a half-applied write, and an explicit `play_order` beside it is two answers
  to one question. The item takes `MAX(play_order) + 1` in the target and **both**
  playlists are renumbered `1..n`, for the same reason `/move` renumbers. The
  target is checked against `playlists` in the statement that writes it —
  `playlist_items.playlist_id` was added by `ALTER TABLE` and has **no** foreign
  key, so nothing below would catch a dangling id. `null` is refused rather than
  ignored (hence `double_option` for a field that is not clearable): an item in no
  playlist is the broken state the field exists to repair.
- The item `overlay` object is stored as SQL `null` unless it would actually draw
  something, so read paths never have to tell "switched off" from "empty".
- **`POST /api/playlist` requires `playlist_id`.** An item in no playlist is one
  no screen would ever play, and nothing would say so. `GET /api/playlist` with no
  `?playlist_id=` still returns everything, which is the legacy shape.
- **`DELETE /api/playlists/{id}` counts and deletes in one statement**
  (`DELETE … AND NOT EXISTS (SELECT 1 FROM playlist_items …)`). Counting first and
  deleting second leaves a window for a `POST /api/playlist` to land in between,
  which is exactly the dangling item the guard exists to prevent. The second query
  runs only on the already-refused path, to tell the operator how many are in the
  way.
- **`POST /api/playlist/{id}/move` renumbers every row to `1..n`** within the
  item's *own* playlist — `ordered_ids_in_playlist` uses `IS`, not `=`, because
  `playlist_id` is nullable and SQL never matches two `NULL`s — instead of
  swapping two values. `play_order` is typed by hand in the UI, so duplicates and
  gaps accumulate, and a pairwise swap between two rows sharing an order does
  nothing.
- Nullable-clearable fields (`start_date`, `end_date`) need
  `Option<Option<String>>` with
  `#[serde(default, deserialize_with = "double_option")]`. Without it a JSON
  `null` collapses to the outer `None` and the field can never be cleared.
- Handlers that can reject answer with `{ "error": "..." }` and the UI shows that
  string inline. Everything else follows the swallow-and-log rule below.

## Conventions

- **Swallow handler DB errors** (`let _ = …` / `unwrap_or_default`) so the display
  never dies on a bad request — but `error!`-log first.
- The UI is dependency-free vanilla HTML/JS. Build rows with `textContent` /
  `createElement`, **never `innerHTML` interpolation**: filenames and URLs are
  attacker-influenced. `playlist.html` funnels this through a small `el()` helper.
- **A page that polls must not re-render what it polls into.** `playlist.html`
  polls every 2 s and updates badges and highlight classes only; the cards *are*
  the edit form, so a re-render wipes whatever the operator is typing. Cards with
  unsaved edits are tracked in a `dirty` set and carried across list reloads.
  `displays.html` polls the same way and keeps that **per card**, not per page:
  every card but the ones being edited is rebuilt from what the server just said.
  Skipping the whole reload while one card is dirty would hide a display losing
  its `declared` status — the screen-was-removed case that page exists to carry
  out — for as long as an edit sits open elsewhere.
- **Clamp every time before it becomes a `Duration`** (`Advance::clamped`). A
  negative duration once became about 584 billion years and froze the playlist
  on one item.
- Sizes that reach the screen are in `vmin`/`vw`, not pixels.
