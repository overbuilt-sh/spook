// Served as /resources/testdriver-vendor.js, which is there for browsers to
// fill in. Turns what tests want the user to do into single steps, which the
// runner asks for and does with the page's real input.
(() => {
  // Frames use that of the page, as the runner only asks there.
  let outer, shared;
  // A window of another origin that does things for this one.
  let helper;

  const start = () => {
    const waiting = [];
    let current;
    return {
      place: [0, 0],
      // 1 is shift, 2 control, 4 alt and 8 meta.
      modifiers: 0,
      /** What the last step found out. */
      answer: undefined,
      /** Each step is a function that returns what to do, as fields. */
      add: step => new Promise((resolve, reject) => waiting.push({ step, resolve, reject })),
      /** The runner did the last step and wants the next one. */
      next() {
        const last = current;
        last?.resolve(this.answer);
        this.answer = undefined;
        current = waiting.shift();
        // Whoever waited for the last step may want another one right away.
        if (!current) return last ? "again" : "";
        try {
          return current.step().join("\t");
        } catch (error) {
          current.reject(error);
          current = undefined;
          return this.next();
        }
      },
    };
  };

  /** Lets another window's page do what this one wants. */
  function use(context) {
    helper = undefined;
    try {
      outer = context.top.document && context.top;
      shared = outer.__driver ??= start();
    } catch {
      helper = context;
    }
  }
  use(window);

  const asked = new Map();

  function ask(action, ...values) {
    const id = Math.random();
    helper.postMessage({ type: "testdriver-command", id, action, values }, "*");
    return new Promise((resolve, reject) => asked.set(id, { resolve, reject }));
  }

  addEventListener("message", async event => {
    const { type, id, action, values, answer, error } = event.data ?? {};
    if (type === "testdriver-command") {
      event.stopImmediatePropagation();
      const complete = { type: "testdriver-complete", id };
      try {
        complete.answer = await EVERYWHERE[action](...values);
      } catch (error) {
        complete.error = String(error);
      }
      event.source.postMessage(complete, "*");
    } else if (type === "testdriver-complete") {
      event.stopImmediatePropagation();
      if (error) asked.get(id)?.reject(new Error(error));
      else asked.get(id)?.resolve(answer);
      asked.delete(id);
    }
  });

  const NAMES = {
    E003: "Backspace", E004: "Tab", E005: "Clear", E006: "Enter", E007: "Enter", E008: "Shift", E009: "Control",
    E00A: "Alt", E00B: "Pause", E00C: "Escape", E00D: " ", E00E: "PageUp", E00F: "PageDown", E010: "End",
    E011: "Home", E012: "ArrowLeft", E013: "ArrowUp", E014: "ArrowRight", E015: "ArrowDown", E016: "Insert",
    E017: "Delete", E018: ";", E019: "=", E024: "*", E025: "+", E026: ",", E027: "-", E028: ".", E029: "/",
    E03D: "Meta", E050: "Shift", E051: "Control", E052: "Alt", E053: "Meta", E054: "PageUp", E055: "PageDown",
    E056: "End", E057: "Home", E058: "ArrowLeft", E059: "ArrowUp", E05A: "ArrowRight", E05B: "ArrowDown",
    E05C: "Insert", E05D: "Delete",
  };
  for (let i = 0; i < 10; i++) NAMES[(0xe01a + i).toString(16).toUpperCase()] = String(i);
  for (let i = 0; i < 12; i++) NAMES[(0xe031 + i).toString(16).toUpperCase()] = `F${i + 1}`;

  const CODES = {
    " ": "Space", "`": "Backquote", "~": "Backquote", "-": "Minus", _: "Minus", "=": "Equal", "+": "Equal",
    "[": "BracketLeft", "{": "BracketLeft", "]": "BracketRight", "}": "BracketRight", "\\": "Backslash",
    "|": "Backslash", ";": "Semicolon", ":": "Semicolon", "'": "Quote", '"': "Quote", ",": "Comma", "<": "Comma",
    ".": "Period", ">": "Period", "/": "Slash", "?": "Slash",
  };
  [..."!@#$%^&*("].forEach((sign, i) => CODES[sign] = `Digit${i + 1}`);
  CODES[")"] = "Digit0";

  const MODIFIERS = { Shift: 1, Control: 2, Alt: 4, Meta: 8 };

  function keyOf(character) {
    const point = character.codePointAt(0);
    const key = NAMES[point.toString(16).toUpperCase()] ?? character;
    let code = key;
    if (/^[a-z]$/i.test(key)) code = `Key${key.toUpperCase()}`;
    else if (/^[0-9]$/.test(key)) code = `Digit${key}`;
    else if (key in MODIFIERS) code = key + (point >= 0xe050 ? "Right" : "Left");
    else if ([...key].length === 1) code = CODES[key] ?? "";
    return [key, code];
  }

  function pressKey(kind, character) {
    const [key, code] = keyOf(character);
    const bit = MODIFIERS[key] ?? 0;
    if (kind === "keyDown") shared.modifiers |= bit;
    else shared.modifiers &= ~bit;
    return [kind, shared.modifiers, key, code];
  }

  /** The place of a frame's corner in the page. */
  function cornerOf(view) {
    const corner = [0, 0];
    for (; view !== outer; view = view.parent) {
      const frame = view.frameElement;
      const box = frame.getBoundingClientRect();
      corner[0] += box.left + frame.clientLeft;
      corner[1] += box.top + frame.clientTop;
    }
    return corner;
  }

  /** Where in the page an action happens. */
  function placeOf({ x, y, origin = "viewport" }, view) {
    if (origin === "pointer") return [shared.place[0] + x, shared.place[1] + y];
    if (origin === "viewport") {
      const [left, top] = cornerOf(view);
      return [left + x, top + y];
    }
    const own = origin.ownerDocument.defaultView;
    const [left, top] = cornerOf(own);
    const box = origin.getClientRects()[0];
    if (!box) throw new Error("the element has no box");
    const middle = (from, to, most) => (Math.max(0, from) + Math.min(most, to)) / 2;
    return [
      left + Math.floor(middle(box.left, box.right, own.innerWidth)) + x,
      top + Math.floor(middle(box.top, box.bottom, own.innerHeight)) + y,
    ];
  }

  function moveTo(place) {
    if (place[0] < 0 || place[1] < 0 || place[0] > outer.innerWidth || place[1] > outer.innerHeight) {
      throw new Error("move target out of bounds");
    }
    shared.place = place;
    return ["pointerMove", shared.modifiers, ...place];
  }

  const button = (kind, button = 0) => [kind, shared.modifiers, ...shared.place, button];

  /** What one action of a source is as a step, if anything. */
  function stepOf(action, view) {
    switch (action.type) {
      case "keyDown":
      case "keyUp":
        return () => pressKey(action.type, action.value);
      case "pointerMove":
        return () => moveTo(placeOf(action, view));
      case "pointerDown":
      case "pointerUp":
        return () => button(action.type, action.button);
      case "scroll":
        return () => ["scroll", shared.modifiers, ...placeOf(action, view), action.deltaX, action.deltaY];
      case "pause":
        return undefined;
    }
    throw new Error(`there is no action ${action.type}`);
  }

  /** What works from windows of other origins too. */
  const EVERYWHERE = {
    set_permission: ({ descriptor, state }) => {
      if (helper) return ask("set_permission", { descriptor, state });
      return shared.add(() => ["permit", 0, descriptor.name, state]);
    },
    set_geolocation_override: ({ coordinates, error }) => {
      if (helper) return ask("set_geolocation_override", { coordinates, error });
      const { latitude, longitude, accuracy = 1, altitude, altitudeAccuracy, heading, speed } = coordinates ?? {};
      const fields = [latitude, longitude, accuracy, altitude, altitudeAccuracy, heading, speed];
      const kind = coordinates ? "place" : error ? "noPlace" : "anyPlace";
      return shared.add(() => [kind, 0, ...(coordinates ? fields : [])]);
    },
    get_all_cookies: () => helper ? ask("get_all_cookies") : shared.add(() => ["cookies", 0]),
    get_named_cookie: async name => (await EVERYWHERE.get_all_cookies()).find(cookie => cookie.name === name),
    delete_all_cookies: () => helper ? ask("delete_all_cookies") : shared.add(() => ["deleteCookies", 0]),
  };

  /** What a screen reader hears of an element. */
  const about = (element, kind) => shared.add(() => (shared.element = element, [kind, 0]));

  const wait = time => new Promise(resolve => setTimeout(resolve, time));

  const { bidi } = window.test_driver_internal;
  if (bidi?.permissions) bidi.permissions.set_permission = EVERYWHERE.set_permission;
  if (bidi?.emulation) bidi.emulation.set_geolocation_override = EVERYWHERE.set_geolocation_override;

  Object.assign(window.test_driver_internal, {
    in_automation: true,

    async click(element, { x, y }) {
      const view = element.ownerDocument.defaultView;
      await shared.add(() => moveTo(placeOf({ x, y }, view)));
      await shared.add(() => button("pointerDown"));
      await shared.add(() => button("pointerUp"));
    },

    async consume_user_activation(context) {
      const { userActivation } = (context ?? window).navigator;
      let wasActive;
      await shared.add(() => (wasActive = userActivation.isActive, ["useActivation", 0]));
      return wasActive;
    },

    async generate_test_report(message) {
      await shared.add(() => ["report", 0, message]);
    },

    async send_keys(element, keys) {
      if (element.type === "file") throw new Error("files cannot be chosen");
      if (element.ownerDocument.activeElement !== element) {
        element.focus();
        const end = element.value?.length;
        // Only some controls have a selection.
        if (typeof element.selectionStart === "number") element.setSelectionRange(end, end);
      }
      const held = [];
      for (const character of keys) {
        const [key] = keyOf(character);
        await shared.add(() => pressKey("keyDown", character));
        if (key in MODIFIERS) held.push(character);
        else await shared.add(() => pressKey("keyUp", character));
      }
      for (const character of held) await shared.add(() => pressKey("keyUp", character));
    },

    async get_computed_role(element) {
      return (await about(element, "role"))?.role ?? "";
    },

    async get_computed_label(element) {
      return (await about(element, "role"))?.label ?? "";
    },

    get_accessibility_properties_for_element: element => about(element, "accessible"),

    get_accessibility_properties_for_accessibility_node: id => shared.add(() => ["accessible", 0, id]),

    set_test_context: use,
    ...EVERYWHERE,

    async action_sequence(sources, context = null) {
      const view = context ?? window;
      for (const { type, parameters } of sources) {
        if (type === "pointer" && parameters?.pointerType !== "mouse") {
          throw new Error(`there is no ${parameters?.pointerType} here`);
        }
      }
      const ticks = Math.max(0, ...sources.map(({ actions }) => actions.length));
      for (let tick = 0; tick < ticks; tick++) {
        const actions = sources.map(({ actions }) => actions[tick]).filter(Boolean);
        for (const action of actions) {
          const step = stepOf(action, view);
          if (step) await shared.add(step);
        }
        await wait(Math.max(0, ...actions.map(({ duration }) => duration ?? 0)));
      }
    },
  });
})();
