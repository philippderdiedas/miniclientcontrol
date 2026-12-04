// The overlay runtime: badges the operator can put on top of whatever the
// playlist is showing.
//
// There are two sources -- a global overlay and the current playlist item's own
// -- and they are additive, so the runtime takes a *list* of layers. Layers that
// want the same corner share one box, stacked in order, and the first layer in a
// box decides how it looks; layers in different corners get their own box. That
// rule is what lets "clock, always" and "QR for this item" coexist without
// anybody computing offsets by hand.
//
// This is injected into *foreign* pages, so it defends itself on five fronts
// that a normal widget never has to think about:
//
//  * **The page's CSS.** A shadow root plus `all: initial` on the container, so
//    a dashboard's `div { display: none }` or its font stack cannot reach in.
//  * **The page's CSP.** A shadow root is not a CSP boundary: a nonce-based
//    `style-src` with no 'unsafe-inline' drops a `<style>` we append while
//    leaving the element in the DOM, so the badge keeps its text and loses every
//    rule -- unpositioned, unstyled, 16px. Our rules therefore travel as a
//    *constructable* stylesheet, which is CSSOM and not governed by `style-src`.
//  * **The top layer.** An element in fullscreen (a video, some dashboards)
//    covers *every* z-index there is. A manual popover is in the top layer, so
//    it stays visible; the z-index below is only the fallback for browsers
//    without popover support.
//  * **Pages that rebuild themselves.** SPAs replace whole subtrees, taking the
//    overlay with them. A MutationObserver puts it back, so a display cannot end
//    up silently missing its notice.
//  * **The network, which is not ours.** Nothing here fetches anything. Chromium's
//    Local Network Access refuses a request from a public origin to 127.0.0.1 --
//    `fetch` and `<img>` alike -- without a permission click, and a kiosk has
//    nobody to click it. So the QR arrives as a module matrix and is drawn as
//    inline SVG, which an `img-src` CSP cannot refuse either, and an image
//    arrives as a `data:` URI.
//
// Like `autoscroll.js` this file is both served over HTTP and `include_str!`-ed
// into the binary, and it must stay idempotent: it is evaluated again after
// every navigation because a strict CSP can stop the pre-navigation injection
// from running.

(function () {
  'use strict';

  if (globalThis.__ov) return;

  const HOST_PREFIX = '__mcc_overlay';
  const GRID = 24;

  // A box's place on the 24x24 grid, as a rectangle. The box centres inside it.
  function validRegion(r) {
    return r && [r.x, r.y, r.w, r.h].every((n) => Number.isFinite(Number(n)));
  }
  function regionKey(r) {
    return `${r.x}-${r.y}-${r.w}-${r.h}`;
  }
  // The invisible frame the box centres in: fixed at the region, flex-centred.
  function regionFrameCss(r) {
    return `position: fixed; inset: auto;`
      + ` left: ${(r.x / GRID) * 100}%; top: ${(r.y / GRID) * 100}%;`
      + ` width: ${(r.w / GRID) * 100}%; height: ${(r.h / GRID) * 100}%;`
      + ` display: flex; align-items: center; justify-content: center;`;
  }

  let payload = null;
  // Set while a display page is showing something the overlay must not sit on
  // top of -- a pairing code, or the standing code on the idle screen. The
  // configuration is kept, so coming back is instant and needs no server round
  // trip. This is the display's own call: only it knows what it is showing.
  //
  // Seeded from a global the page can set *before* this script runs. That order
  // really happens: a pairing code arrives on the socket within a second of the
  // page loading, while the controller injects this runtime only after its
  // readiness waits -- so a page that could only call `suspend()` would be
  // covered by the very overlay it asked to stand down.
  let suspended = !!globalThis.__ovSuspend;
  // One entry per region in use, keyed by `regionKey`: { host, shadow }.
  const boxes = new Map();
  let ticker = null;
  let observer = null;
  let resizeObs = null;
  let seededAt = null;

  function ensureHost(region) {
    const key = regionKey(region);
    const id = HOST_PREFIX + '_' + key;
    let entry = boxes.get(key);
    let host = entry && entry.host;

    if (!host || !host.isConnected) {
      host = document.getElementById(id);
    }
    if (!host) {
      host = document.createElement('div');
      host.id = id;
      // "manual" and not "auto": an auto popover closes on the next click or
      // Escape anywhere on the page, and this one is not the page's to dismiss.
      host.setAttribute('popover', 'manual');
      entry = null;
    }
    if (!host.isConnected) {
      (document.body || document.documentElement).appendChild(host);
    }

    // Reset every property the page could have inherited into the host, then
    // place the region frame the box will centre inside.
    host.style.cssText = 'all: initial; margin: 0; padding: 0; border: 0; '
      + 'background: transparent; z-index: 2147483647; pointer-events: none; '
      + regionFrameCss(region);

    if (host.showPopover) {
      try {
        host.showPopover();
      } catch (_) {
        // Already showing, or the element was re-attached: harmless either way.
      }
    }

    const shadow = host.shadowRoot || host.attachShadow({ mode: 'open' });
    entry = { host, shadow };
    boxes.set(key, entry);
    return entry;
  }

  // Watch for the page throwing the overlay away. Cheap: one observer for the
  // whole document, and it only ever does work when the host is really gone.
  function watch() {
    if (observer) return;
    observer = new MutationObserver(() => {
      if (!layers().length) return;
      for (const entry of boxes.values()) {
        if (!entry.host.isConnected) {
          render();
          return;
        }
      }
    });
    observer.observe(document.documentElement, { childList: true, subtree: true });
  }

  function formatTime(now, withSeconds) {
    const parts = { hour: '2-digit', minute: '2-digit' };
    if (withSeconds) parts.second = '2-digit';
    return now.toLocaleTimeString((payload && payload.locale) || undefined, parts);
  }

  function formatDate(now) {
    return now.toLocaleDateString((payload && payload.locale) || undefined,
      { weekday: 'long', day: 'numeric', month: 'long', year: 'numeric' });
  }

  function layers() {
    return payload && Array.isArray(payload.layers) ? payload.layers : [];
  }

  function hasContent(layer) {
    return !!(layer.text || layer.image_data || layer.show_clock || layer.show_date
              || (layer.qr_modules && layer.qr_modules.length));
  }

  // The box style comes from its *first* layer: when a global overlay and an
  // item overlay share a corner they are one box, and two competing background
  // colours in one box would look like a bug rather than a choice.
  // rgba() from a hex colour and an alpha, because the two are stored apart: a
  // CSS string in the settings failed silently on a typo, and there is nobody in
  // front of the screen to notice a box that lost its background.
  function rgba(hex, alpha) {
    const digits = String(hex || '').replace('#', '');
    const full = digits.length === 3
      ? digits.split('').map((c) => c + c).join('')
      : digits.slice(0, 6);
    const value = parseInt(full, 16);
    if (!Number.isFinite(value) || full.length !== 6) return `rgba(0,0,0,${alpha})`;
    return `rgba(${(value >> 16) & 255},${(value >> 8) & 255},${value & 255},${alpha})`;
  }

  function boxBackground(style) {
    if (style.plain) return 'transparent';
    // The escape hatch wins when it is set: it exists for the gradient nobody
    // wanted to express as one colour.
    if (style.background_css) return style.background_css;
    return rgba(style.background_color, style.background_alpha);
  }

  // How big the drawn region is, as a factor. The reference is 4 grid cells --
  // the default region's short edge -- so a default region draws exactly what it
  // did before, a bigger one scales the badge up and a smaller one down. The
  // short edge, not the area, so a wide thin banner does not blow up text that
  // its width cannot hold anyway.
  const REGION_REF = 4;
  function regionScale(region) {
    return Math.min(region.w, region.h) / REGION_REF;
  }

  // Alignment, as the three CSS properties it drives. Auto-fit is always centred
  // (the fill percentage is its margin), so this is consulted in manual mode only.
  const ALIGN = {
    center: { flex: 'center', text: 'center', origin: 'center center' },
    left: { flex: 'flex-start', text: 'left', origin: 'left center' },
    right: { flex: 'flex-end', text: 'right', origin: 'right center' },
  };

  function styles(style) {
    // The box *is* the drawn region: it fills the host frame, which is sized to
    // the region, so what the operator draws in the editor is what stands on the
    // screen. The content lives in `.fitwrap` inside it; in auto-fit mode that
    // wrapper is scaled (in `render`) to fill the box, and in manual mode it keeps
    // the font size and spacing the operator set. Sizes are in vmin so one
    // configuration looks the same on a 1080p panel and a portrait 4K one.
    const scale = regionScale(style.region);
    const auto = style.fit === 'auto';
    const align = auto ? ALIGN.center : (ALIGN[style.align] || ALIGN.center);
    // Auto-fit uses the fill percentage for its breathing room, so the box itself
    // carries no padding then -- padding would be counted twice.
    const pad = auto ? '0' : `${style.padding}em ${style.padding * 1.4}em`;
    const gap = auto ? '0.5em' : `${style.gap}em`;
    const iconMax = auto ? 6 : style.icon_max;
    return `
      :host { all: initial; }
      .box {
        position: static;
        box-sizing: border-box;
        width: 100%;
        height: 100%;
        display: flex;
        align-items: center;
        justify-content: ${align.flex};
        padding: ${pad};
        border-radius: 0.5em;
        background: ${boxBackground(style)};
        color: ${rgba(style.color, style.color_alpha)};
        font-family: system-ui, sans-serif;
        font-size: ${style.size * scale}vmin;
        line-height: 1.25;
        font-weight: 600;
        overflow: hidden;
      }
      .box.plain { background: transparent; padding: 0; border-radius: 0; }
      .fitwrap {
        display: flex;
        flex-direction: column;
        align-items: ${align.flex};
        justify-content: center;
        gap: ${gap};
        text-align: ${align.text};
        white-space: pre-wrap;
        overflow-wrap: anywhere;
        transform-origin: ${align.origin};
      }
      .layer { display: flex; flex-direction: column; align-items: ${align.flex}; gap: 0.3em; }
      .clock { font-variant-numeric: tabular-nums; font-size: 1.6em; font-weight: 700; }
      .date { opacity: 0.85; font-size: 0.85em; font-weight: 500; }
      img.logo { max-width: 100%; max-height: ${iconMax}em; object-fit: contain; }
      .qr { width: ${style.qr_size * scale}vmin; height: ${style.qr_size * scale}vmin; display: block;
             background: #fff; border-radius: 0.3em; }
      /* The QR row is flex, so text-align does not reach it -- it is centred too. */
      .qrwrap { display: flex; align-items: center; gap: 0.6em; justify-content: center; }
      .qrlabel { font-size: 0.8em; font-weight: 500; }
    `;
  }

  // The QR code, drawn from the modules the controller sent.
  //
  // Inline SVG rather than an image: nothing is fetched (see the top of the file),
  // and inline DOM is not governed by `img-src`, so this survives a page whose CSP
  // would refuse even a `data:` URI. Runs of dark modules become one rect each,
  // which keeps a version-6 code at a few dozen nodes instead of a thousand.
  const QUIET = 2;

  function qrSvg(rows) {
    const size = rows.length;
    if (!size) return null;
    const span = size + QUIET * 2;
    const NS = 'http://www.w3.org/2000/svg';

    const svg = document.createElementNS(NS, 'svg');
    svg.setAttribute('class', 'qr');
    svg.setAttribute('viewBox', `0 0 ${span} ${span}`);
    // The quiet zone has to be light or a scanner may not find the code, and the
    // box behind it is usually dark.
    svg.setAttribute('shape-rendering', 'crispEdges');

    const paper = document.createElementNS(NS, 'rect');
    paper.setAttribute('width', String(span));
    paper.setAttribute('height', String(span));
    paper.setAttribute('fill', '#fff');
    svg.appendChild(paper);

    rows.forEach((row, y) => {
      let runStart = -1;
      for (let x = 0; x <= row.length; x++) {
        const dark = row[x] === '1';
        if (dark && runStart < 0) runStart = x;
        if (!dark && runStart >= 0) {
          const rect = document.createElementNS(NS, 'rect');
          rect.setAttribute('x', String(runStart + QUIET));
          rect.setAttribute('y', String(y + QUIET));
          rect.setAttribute('width', String(x - runStart));
          rect.setAttribute('height', '1');
          rect.setAttribute('fill', '#000');
          svg.appendChild(rect);
          runStart = -1;
        }
      }
    });

    return svg;
  }

  // One layer's content, without any of the box's own styling.
  function renderLayer(layer) {
    const group = document.createElement('div');
    group.className = 'layer';

    if (layer.image_data) {
      const img = document.createElement('img');
      img.className = 'logo';
      // A `data:` URI, not a URL: see the note at the top about Local Network
      // Access. This is the one element the overlay cannot draw itself.
      img.src = layer.image_data;
      img.alt = '';
      group.appendChild(img);
    }

    if (layer.text) {
      const text = document.createElement('div');
      // textContent, never innerHTML: this string is typed in the admin UI and
      // lands inside pages we do not own.
      text.textContent = layer.text;
      group.appendChild(text);
    }

    if (layer.show_clock) {
      const clock = document.createElement('div');
      clock.className = 'clock';
      clock.dataset.clock = layer.show_seconds ? 'seconds' : 'minutes';
      group.appendChild(clock);
    }

    if (layer.show_date) {
      const date = document.createElement('div');
      date.className = 'date';
      date.dataset.date = '1';
      group.appendChild(date);
    }

    const qr = layer.qr_modules && layer.qr_modules.length ? qrSvg(layer.qr_modules) : null;
    if (qr) {
      const wrap = document.createElement('div');
      wrap.className = 'qrwrap';
      if (layer.qr_label) {
        const label = document.createElement('div');
        label.className = 'qrlabel';
        label.textContent = layer.qr_label;
        wrap.appendChild(label);
      }
      wrap.appendChild(qr);
      group.appendChild(wrap);
    }

    return group;
  }

  // Our rules, in a form the page's CSP cannot drop. `new CSSStyleSheet()` plus
  // `adoptedStyleSheets` is CSSOM, and CSP governs style *elements* and style
  // *attributes*, not the object model -- so this lands on a page whose
  // `style-src` would refuse the equivalent `<style>`. Returns null where the
  // constructor is missing, leaving the caller its old path, which is no worse
  // than what it replaces.
  function adoptSheet(shadow, css) {
    if (typeof CSSStyleSheet !== 'function' || !('adoptedStyleSheets' in shadow)) {
      return null;
    }
    try {
      const sheet = new CSSStyleSheet();
      sheet.replaceSync(css);
      shadow.adoptedStyleSheets = [sheet];
      return sheet;
    } catch (_) {
      return null;
    }
  }

  // Auto-fit: scale the content wrapper so it fills the box to `autoFill` percent,
  // keeping the aspect ratio and anchoring to the box's alignment edge. A manual
  // box has `autoFill` 0, so this resets its transform and leaves the size the
  // operator chose. `offsetWidth/Height` is the untransformed layout size, which
  // is what must be measured; the box's own inner size comes from `clientWidth`.
  function fitBox(entry) {
    const { box, fitwrap, autoFill } = entry;
    if (!box || !fitwrap) return;
    fitwrap.style.transform = 'none';
    if (!autoFill) return;
    const bw = box.clientWidth;
    const bh = box.clientHeight;
    const fw = fitwrap.offsetWidth;
    const fh = fitwrap.offsetHeight;
    if (!bw || !bh || !fw || !fh) return;
    const k = (autoFill / 100) * Math.min(bw / fw, bh / fh);
    if (Number.isFinite(k) && k > 0) fitwrap.style.transform = `scale(${k})`;
  }

  function fitAll() {
    for (const entry of boxes.values()) fitBox(entry);
  }

  // Measure after a layout pass, or the natural size reads back as 0.
  function scheduleFit() {
    if (typeof requestAnimationFrame === 'function') requestAnimationFrame(fitAll);
    else fitAll();
  }

  // One observer for every box: the panel can change size (a resolution change, a
  // rotate) without the overlay being re-applied, and an auto-fit box has to
  // follow it. Harmless for a manual box -- `fitBox` resets and returns.
  function observeResize(entry) {
    if (typeof ResizeObserver !== 'function') return;
    if (!resizeObs) {
      resizeObs = new ResizeObserver(() => scheduleFit());
    }
    try { resizeObs.observe(entry.box); } catch (_) { /* detached */ }
  }

  function render() {
    const active = suspended ? [] : layers().filter(hasContent);
    if (!active.length) {
      remove();
      return;
    }

    watch();

    // Group by region, keeping the given order: the global layer comes first, so
    // it sits at the top of a shared box and decides its style. The region
    // object is carried on the group so `ensureHost` can place the frame.
    const grouped = new Map();
    for (const layer of active) {
      const key = regionKey(layer.region);
      if (!grouped.has(key)) grouped.set(key, { region: layer.region, layers: [] });
      grouped.get(key).layers.push(layer);
    }

    // Regions nobody wants any more lose their box, or an item's badge would
    // linger after the playlist moved on.
    for (const [key, entry] of [...boxes.entries()]) {
      if (!grouped.has(key)) {
        dropBox(key, entry);
      }
    }

    for (const [key, { region, layers: group }] of grouped) {
      const { shadow } = ensureHost(region);
      const css = styles(group[0]);

      const box = document.createElement('div');
      box.className = 'box' + (group[0].plain ? ' plain' : '');
      const fitwrap = document.createElement('div');
      fitwrap.className = 'fitwrap';
      for (const layer of group) {
        fitwrap.appendChild(renderLayer(layer));
      }
      box.appendChild(fitwrap);

      if (adoptSheet(shadow, css)) {
        shadow.replaceChildren(box);
      } else {
        const style = document.createElement('style');
        style.textContent = css;
        shadow.replaceChildren(style, box);
      }

      // Remember what auto-fit needs: the fill fraction (0 in manual mode, which
      // turns scaling off) and the two elements it measures.
      const entry = boxes.get(key);
      if (entry) {
        // A persisting region (the global box across item changes) gets a fresh
        // box every render; unobserve the superseded one, or the single observer
        // keeps a strong reference to every detached box div for the life of the
        // page -- a slow leak over a kiosk's long uptime.
        if (resizeObs && entry.box && entry.box !== box) {
          try { resizeObs.unobserve(entry.box); } catch (_) { /* already gone */ }
        }
        entry.box = box;
        entry.fitwrap = fitwrap;
        entry.autoFill = group[0].fit === 'auto' ? group[0].fill : 0;
        observeResize(entry);
        // An image changes the content's size only once it has loaded, so refit
        // then -- the natural size before load is the empty alt box.
        for (const img of fitwrap.querySelectorAll('img')) {
          img.addEventListener('load', () => fitBox(entry), { once: true });
        }
      }
    }

    // Measure after the browser has laid the boxes out, or the natural size is 0.
    scheduleFit();

    tick();

    if (ticker) clearInterval(ticker);
    const wantsClock = active.some((layer) => layer.show_clock || layer.show_date);
    const wantsSeconds = active.some((layer) => layer.show_clock && layer.show_seconds);
    if (wantsClock) {
      ticker = setInterval(tick, wantsSeconds ? 1000 : 15000);
    }
  }

  function tick() {
    const now = new Date();
    let refit = false;
    for (const entry of boxes.values()) {
      const { shadow } = entry;
      for (const node of shadow.querySelectorAll('[data-clock]')) {
        node.textContent = formatTime(now, node.dataset.clock === 'seconds');
      }
      for (const node of shadow.querySelectorAll('[data-date]')) {
        node.textContent = formatDate(now);
      }
      // The clock and date change width, so an auto-fit box has to be remeasured;
      // a manual one keeps its size and needs none.
      if (entry.autoFill) refit = true;
    }
    if (refit) scheduleFit();
  }

  function dropBox(position, entry) {
    if (resizeObs && entry.box) {
      try { resizeObs.unobserve(entry.box); } catch (_) { /* already gone */ }
    }
    if (entry.host.hidePopover) {
      try { entry.host.hidePopover(); } catch (_) { /* not shown */ }
    }
    entry.host.remove();
    boxes.delete(position);
  }

  function remove() {
    if (ticker) { clearInterval(ticker); ticker = null; }
    for (const [position, entry] of [...boxes.entries()]) {
      dropBox(position, entry);
    }
  }

  const DEFAULTS = {
    size: 2.4, qr_size: 14,
    // The spacing knobs the operator sets by hand in manual mode, with the
    // defaults matching what this runtime used to hardcode. `fit: 'auto'` makes
    // the box scale its content to fill, and then `fill` (percent) is the only
    // lever -- padding/gap/align are the manual path's.
    fit: 'manual', fill: 90, padding: 0.5, gap: 0.5, icon_max: 6, align: 'center',
    background_color: '#000000', background_alpha: 0.65, plain: false,
    background_css: '', color: '#ffffff', color_alpha: 1,
    region: { x: 18, y: 20, w: 6, h: 4 },
  };

  function normalize(layer) {
    const merged = { ...DEFAULTS, ...layer };
    for (const key of ['size', 'qr_size', 'background_alpha', 'color_alpha',
                       'fill', 'padding', 'gap', 'icon_max']) {
      const value = Number(merged[key]);
      merged[key] = Number.isFinite(value) ? value : DEFAULTS[key];
    }
    if (merged.fit !== 'auto') merged.fit = 'manual';
    if (!['center', 'left', 'right'].includes(merged.align)) merged.align = 'center';
    if (!validRegion(merged.region)) merged.region = DEFAULTS.region;
    return merged;
  }

  // A heartbeat: how many frames the compositor has let this page paint. It is
  // what tells a frozen screen from a still one -- a dashboard showing the same
  // numbers for an hour still ticks every frame, while a compositor that hangs
  // stops it dead even though the page's JavaScript and CDP keep answering
  // (measured on kiosk2 with Xorg stopped: 4 frames in 5 s, evaluate fine).
  // Top frame only, once per document: every seeded registration runs this.
  if (window.top === window && !globalThis.__ovFramesLoop) {
    globalThis.__ovFramesLoop = true;
    globalThis.__ovFrames = 0;
    const tick = () => {
      globalThis.__ovFrames += 1;
      requestAnimationFrame(tick);
    };
    requestAnimationFrame(tick);
  }

  globalThis.__ov = {
    // One entry point, called with every layer that should be on screen: the
    // controller has no way to know what the page currently shows, so every
    // apply is a full replacement rather than a diff.
    apply(next) {
      const given = next && typeof next === 'object' ? next : {};
      payload = {
        locale: given.locale || undefined,
        layers: (Array.isArray(given.layers) ? given.layers : []).map(normalize),
      };
      render();
      return boxes.size > 0;
    },
    clear() {
      payload = null;
      remove();
    },
    // Called by our own display pages while they show a connection code: the
    // overlay is in the top layer, so without this it wins and the code is the
    // thing that gets covered.
    suspend() {
      globalThis.__ovSuspend = true;
      if (suspended) return;
      suspended = true;
      render();
    },
    resume() {
      globalThis.__ovSuspend = false;
      if (!suspended) return;
      suspended = false;
      render();
    },
    state() {
      return {
        installed: true,
        suspended,
        // How many seeded registrations ran in this document, and when the seed
        // was applied (ms since the document started), or null. The first is how
        // a leaked registration shows up -- each would run again on every
        // navigation -- and the second is how "the badge was there before the
        // controller got to it" is told apart from "the controller was quick".
        seeds: Number(globalThis.__ovSeeds) || 0,
        frames: typeof globalThis.__ovFrames === 'number' ? globalThis.__ovFrames : null,
        seededAt,
        boxes: boxes.size,
        positions: [...boxes.keys()],
        layers: layers().length,
        attached: [...boxes.values()].every((entry) => entry.host.isConnected)
          && boxes.size > 0,
        inTopLayer: [...boxes.values()].every((entry) => {
          try { return entry.host.matches(':popover-open'); } catch (_) { return false; }
        }) && boxes.size > 0,
      };
    },
  };

  // The controller registers this runtime for the *next* document with the
  // payload it should start from, so the badge is drawn before that document's
  // first paint instead of after the readiness waits -- which is what made it
  // blink at every item change. Same shape as `__ovSuspend`: a value that
  // exists before this runtime does.
  //
  // Top frame only: the registered script runs in every frame, and an iframe
  // drawing its own copy is a second clock in the middle of a dashboard.
  //
  // And not before there is a root element. The registration runs on document
  // creation, which comes before the parser's `<html>`, and both `appendChild`
  // and `MutationObserver.observe` throw on a null root -- which would take the
  // runtime down before `__ov` could be used by anybody.
  if (globalThis.__ovSeed && window.top === window) {
    const seed = globalThis.__ovSeed;
    const applySeed = () => {
      // The controller may have applied a newer payload in the meantime.
      if (payload) return;
      globalThis.__ov.apply(seed);
      seededAt = Math.round(performance.now());
    };
    if (document.documentElement) {
      applySeed();
    } else {
      const rootWatch = new MutationObserver(() => {
        if (!document.documentElement) return;
        rootWatch.disconnect();
        applySeed();
      });
      rootWatch.observe(document, { childList: true });
    }
  }
})();
