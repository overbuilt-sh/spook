// What a visitor would see and could use, the same way in every browser.
(() => {
  const clean = text => (text || "").replace(/\s+/g, " ").trim();
  const label = element =>
    clean(element.getAttribute("aria-label") || element.innerText || element.title || element.placeholder || element.name)
      .slice(0, 60);
  const view = () => [document.documentElement.clientWidth, innerHeight];

  // The middle of what is in the window, or nothing if that is not much.
  const place = element => {
    const box = element.getBoundingClientRect(), [width, height] = view();
    const left = Math.max(0, box.left), right = Math.min(width, box.right);
    const top = Math.max(0, box.top), bottom = Math.min(height, box.bottom);
    if (right - left < 8 || bottom - top < 8) return null;
    if (element.checkVisibility && !element.checkVisibility({ opacityProperty: true, visibilityProperty: true })) return null;
    return [(left + right) / 2, (top + bottom) / 2];
  };
  const root = node => { while (node && node.parentNode) node = node.parentNode; return node; };
  const isHit = (element, [x, y]) => {
    let hit = document.elementFromPoint(x, y);
    while (hit && hit.shadowRoot && root(element) !== root(hit)) {
      const inner = hit.shadowRoot.elementFromPoint(x, y);
      if (!inner || inner === hit) break;
      hit = inner;
    }
    return !!hit && (element.contains(hit) || hit.contains(element));
  };

  const all = selector => {
    const found = [], roots = [document];
    for (const root of roots) {
      found.push(...root.querySelectorAll(selector));
      for (const element of root.querySelectorAll("*")) if (element.shadowRoot) roots.push(element.shadowRoot);
    }
    return found;
  };
  // Nothing that sends, buys, agrees or signs in.
  const isHarmless = element =>
    !/sign|log ?[io]n|submit|send|buy|cart|accept|agree|allow|subscri|install|download|delete|checkout|account|register|join|donate|get started|start (now|free)/i.test(label(element)) &&
    !(element.localName === "button" && element.type === "submit" && element.form);
  const isOwnLink = link => {
    const url = new URL(link.href, location.href);
    return url.origin === location.origin && url.pathname !== location.pathname && !link.target;
  };
  const kinds = {
    refuse: () => all("button, [role=button]").filter(e =>
      /^(reject|decline|refuse|deny)\b|^(only|use) (necessary|essential)|^necessary only|^essential only/i.test(label(e))),
    menu: () => all("button[aria-haspopup], button[aria-expanded], summary, [role=button][aria-haspopup]").filter(isHarmless),
    tab: () => all("[role=tab]").filter(isHarmless),
    search: () => all("input[type=search], input[name=q], input[name=search], input[name=search_query], input[role=combobox], textarea[name=q], input[placeholder*=earch]"),
    link: () => [...all("main a[href], [role=main] a[href], article a[href]"), ...all("a[href]")].filter(isHarmless).filter(isOwnLink),
  };
  const targets = kind => kinds[kind]().flatMap(element => {
    const at = place(element);
    return at && label(element) ? [{ element, label: label(element), at, hit: isHit(element, at) }] : [];
  });

  const lines = () => (document.body ? document.body.innerText : "").split("\n").map(clean).filter(Boolean);
  globalThis.__visit = {
    facts() {
      const images = all("img").filter(place);
      const used = all("a[href], button, input, select, textarea, [role=button]").map(e => [e, place(e)]).filter(([, at]) => at);
      return {
        lines: lines().slice(0, 1500),
        elements: document.querySelectorAll("*").length,
        height: document.documentElement.scrollHeight,
        width: document.documentElement.scrollWidth,
        scrolled: Math.round(scrollY),
        images: images.length,
        broken: images.filter(i => !i.complete || !i.naturalWidth).map(i => (i.currentSrc || i.src).slice(0, 200)),
        covered: used.filter(([e, at]) => !isHit(e, at)).map(([e]) => e.localName + " " + label(e)),
        usable: used.length,
      };
    },
    find(kind, wanted) {
      const seen = new Set();
      return targets(kind)
        .filter(t => (wanted === undefined || t.label === wanted) && !seen.has(t.label) && seen.add(t.label))
        .slice(0, 5).map(({ label, at, hit }) => ({ label, at, hit }));
    },
    // What a click can change.
    state() {
      return {
        url: location.href,
        lines: lines().length,
        open: all("[aria-expanded=true], dialog[open], details[open], [role=menu], [role=dialog]").filter(place).length,
        focus: document.activeElement ? document.activeElement.localName : "",
        value: document.activeElement && document.activeElement.value || "",
        shown: all("a, button, li, p").filter(place).length,
      };
    },
  };
})();
