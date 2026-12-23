// What the settings page and the first-run guide share: the messages to the shell, the page
// text, and the parts of the form they both have (the API key and the MEMORY.md import).
// Answers come back through window.tsuzukiReply. The pages never receive a saved API key.
(() => {
  "use strict";
  const $ = (id) => document.getElementById(id);
  const pending = new Map();
  let nextId = 1;
  let language = "en";
  // The platform the shell runs on ("macos", or "" for Windows). A text can have a variant for
  // a platform under the key and "Mac" (for example "autostartMac").
  let platform = "";

  const lookup = (key) => (window.TSUZUKI_STRINGS[language] || {})[key] || window.TSUZUKI_STRINGS.en[key];
  const t = (key) => (platform === "macos" && lookup(key + "Mac")) || lookup(key) || key;

  function setPlatform(name) {
    platform = name || "";
  }

  function call(cmd, args = {}) {
    return new Promise((resolve, reject) => {
      const id = nextId++;
      pending.set(id, { resolve, reject });
      window.ipc.postMessage(JSON.stringify({ id, cmd, args }));
    });
  }

  window.tsuzukiReply = (reply) => {
    const waiting = pending.get(reply.id);
    if (!waiting) return;
    pending.delete(reply.id);
    if (reply.ok) waiting.resolve(reply.value);
    else waiting.reject(new Error(reply.error || "error"));
  };

  // Takes a language key the shell sends ("ja", "zh-Hant", ...) or a browser language tag
  // ("ja-JP", "zh-TW", ...). A language without text uses English.
  function setLanguage(code) {
    const strings = window.TSUZUKI_STRINGS;
    if (Object.prototype.hasOwnProperty.call(strings, code)) {
      language = code;
      return;
    }
    const [base, ...rest] = String(code || "").toLowerCase().replace(/_/g, "-").split("-");
    if (base === "zh") {
      const traditional = rest.some((part) => ["hant", "tw", "hk", "mo"].includes(part));
      language = traditional ? "zh-Hant" : "zh-Hans";
    } else {
      language = Object.prototype.hasOwnProperty.call(strings, base) ? base : "en";
    }
  }

  function applyStrings() {
    document.documentElement.lang = language;
    document.title = t(document.body.dataset.title || "pageTitle");
    for (const element of document.querySelectorAll("[data-i18n]")) {
      // A text area keeps what was typed in it unless its value is set, so a new language replaces it.
      if (element.tagName === "TEXTAREA") element.value = t(element.dataset.i18n);
      else element.textContent = t(element.dataset.i18n);
    }
    for (const element of document.querySelectorAll("[data-i18n-placeholder]")) {
      element.placeholder = t(element.dataset.i18nPlaceholder);
    }
    for (const element of document.querySelectorAll("[data-i18n-label]")) {
      element.setAttribute("aria-label", t(element.dataset.i18nLabel));
    }
  }

  function setStatus(message, kind) {
    const status = $("status");
    status.textContent = message || "";
    status.className = kind || "";
  }

  const fail = (error) => setStatus(t("failed") + (error && error.message ? error.message : error), "error");

  // Called with the state of the key ("saved", "missing", "not_needed", or "error") each time it
  // has been looked up.
  let keyListener = () => {};
  // Set when a key was just saved, so that the models that are then fetched are announced.
  let announceModels = false;

  // Shows whether a key is saved for the address that the provider and base URL give.
  let keyTimer = 0;
  let keyLookup = 0;
  function refreshKeyStatus() {
    const lookup = ++keyLookup;
    clearTimeout(keyTimer);
    $("delete-key").hidden = true;
    document.dispatchEvent(new CustomEvent("keystate", { detail: null }));
    keyTimer = setTimeout(async () => {
      try {
        const { provider, base_url } = service.values();
        const info = await call("api_key_status", { provider, base_url });
        if (lookup !== keyLookup) return;
        const badge = $("key-status");
        badge.className = "badge " + (info.state === "saved" ? "ok" : "none");
        badge.textContent = info.state === "saved" ? t("keySaved") : info.state === "missing" ? t("keyMissing") : t("keyNotNeeded");
        $("key-target").textContent = info.endpoint;
        $("delete-key").hidden = info.state !== "saved";
        $("key-warning").hidden = !info.unencrypted;
        $("save-key").disabled = info.state === "not_needed";
        $("api-key").disabled = info.state === "not_needed";
        keyListener(info.state);
        document.dispatchEvent(new CustomEvent("keystate", { detail: info.state }));
      } catch (error) {
        if (lookup !== keyLookup) return;
        $("key-status").textContent = "";
        $("key-target").textContent = String(error.message || error);
        $("key-warning").hidden = true;
        keyListener("error");
        document.dispatchEvent(new CustomEvent("keystate", { detail: "error" }));
      }
    }, 150);
  }

  async function saveKey() {
    const key = $("api-key").value;
    if (!key.trim()) {
      setStatus(t("enterKey"), "error");
      return;
    }
    const { provider, base_url } = service.values();
    await call("set_api_key", { provider, base_url, key });
    $("api-key").value = "";
    setStatus(t("keyStored"), "ok");
    announceModels = true;
    refreshKeyStatus();
  }

  async function deleteKey() {
    const { provider, base_url } = service.values();
    await call("delete_api_key", { provider, base_url });
    setStatus(t("keyDeleted"), "ok");
    refreshKeyStatus();
  }

  // Makes an element with attributes (a true value sets a bare attribute) and children.
  function el(tag, attributes = {}, ...children) {
    const element = document.createElement(tag);
    for (const [name, value] of Object.entries(attributes)) {
      element.setAttribute(name, value === true ? "" : value);
    }
    element.append(...children);
    return element;
  }

  // The choice of AI service. A known service fills in the API format, the address, and the
  // models to suggest; "Other" leaves the API format, address, and model to the user. The fields
  // go in the order they are filled in: service, API key, model. The key comes before the model
  // because the list of models is asked from the service with it.
  const service = (() => {
    const OTHER = "other";
    let presets = [];
    let defaults = {};
    // The models that the program suggests for the shown service, which may be out of date.
    let suggested = [];
    // The known service that is shown, or null for "Other".
    let current = null;
    // The names the service itself lists, or null when they are not known (no key yet, or the
    // service did not answer).
    let fetched = null;
    // Why there is no list from the service, or "".
    let fetchNote = "";
    let fetchTimer = 0;
    let fetchId = 0;

    const trimSlash = (url) => url.replace(/\/+$/, "");

    // The form of the service: the service, the address (only the "Other" service needs one), the
    // API key, and the model.
    function render(container) {
      const label = (target, key) => el("label", { for: target, "data-i18n": key });
      const hint = (key, attributes = {}) => el("p", { class: "hint", "data-i18n": key, ...attributes });
      const details = el(
        "div",
        { class: "field" },
        label("base-url", "baseUrl"),
        el("input", { id: "base-url", type: "url", spellcheck: "false", autocomplete: "off" }),
      );
      const toggle = Object.assign(
        el("button", { id: "model-toggle", type: "button", class: "combo-toggle", "aria-haspopup": "listbox", "aria-expanded": "false", hidden: true }),
        { textContent: "▾" },
      );
      container.replaceChildren(
        el("div", { class: "field connection-compact" }, label("service", "service"), el("select", { id: "service" })),
        el(
          "div",
          { class: "field connection-compact" },
          label("model", "model"),
          el(
            "div",
            { class: "combo" },
            el("input", { id: "model", type: "text", spellcheck: "false", autocomplete: "off" }),
            toggle,
            el("div", { id: "model-pick", class: "combo-list", role: "listbox", hidden: true }),
          ),
          el("p", { id: "model-note", class: "hint" }),
        ),
        details,
        el(
          "div",
          { class: "field" },
          el("label", { id: "key-label", for: "api-key", "data-i18n": "apiKey" }),
          el(
            "div",
            { class: "row", id: "key-row" },
            el("input", { id: "api-key", type: "password", spellcheck: "false", autocomplete: "off" }),
            el("button", { id: "save-key", type: "button", "data-i18n": "saveKey" }),
            el("button", { id: "delete-key", type: "button", hidden: true, "data-i18n": "deleteKey" }),
          ),
          el("p", { class: "hint" }, el("span", { id: "key-status", class: "badge" }), " ", el("span", { id: "key-target", class: "mono" })),
          hint("unencryptedWarning", { id: "key-warning", class: "hint warn-text", role: "alert", hidden: true }),
          hint("apiKeyHint", { id: "api-key-hint" }),
        ),
      );
    }

    // Services with a paid and a free tier: the paid tier's recommendation comes first.
    const TIER_PICKS = {
      gemini: { paid: "gemini-helium", free: "gemini-flash-lite-latest" },
      openrouter: { paid: "openai/gpt-6.2-sol", free: "openrouter/free" },
    };

    // Once the catalog is available, promote only suggestions found in it.
    function showPick() {
      const list = $("model-pick");
      list.replaceChildren();
      closePick();
      const names = fetched || suggested;
      const toggle = $("model-toggle");
      toggle.hidden = names.length === 0;
      if (names.length === 0) return;
      const label = fetched
        ? t("modelPickFetched").replace("{n}", String(fetched.length))
        : t("modelPickSuggested");
      toggle.title = label;
      toggle.setAttribute("aria-label", label);
      const tiers = TIER_PICKS[current?.id];
      if (tiers) {
        const { paid, free } = tiers;
        // OpenRouter's catalog may leave out its routers, so its picks are shown regardless.
        const offered = (name) => current.id === "openrouter" || names.includes(name);
        appendModelGroup(list, "modelPickPaid", offered(paid) ? [paid] : []);
        appendModelGroup(list, "modelPickFree", offered(free) ? [free] : []);
        appendModelGroup(list, "modelPickAll", names.filter((name) => name !== free && name !== paid));
        return;
      }
      const available = new Set(names);
      const recommended = suggested.filter((name) => available.has(name));
      const recommendedIds = new Set(recommended);
      appendModelGroup(list, "modelPickRecommended", recommended);
      appendModelGroup(list, "modelPickAll", names.filter((name) => !recommendedIds.has(name)));
    }

    function appendModelGroup(list, key, names) {
      if (names.length === 0) return;
      const group = el("div", { role: "group", "aria-label": t(key) },
        el("div", { class: "combo-group-label", "aria-hidden": "true" }, t(key)));
      appendModels(group, names);
      list.append(group);
    }

    function appendModels(list, names) {
      for (const name of names) {
        const item = document.createElement("button");
        item.type = "button";
        item.setAttribute("role", "option");
        item.dataset.value = name;
        item.textContent = name;
        list.append(item);
      }
    }

    function closePick() {
      $("model-pick").hidden = true;
      $("model-toggle").setAttribute("aria-expanded", "false");
    }

    // The note under the model: why there is no list from the service, or that the model in the
    // field is not in the list.
    function showNote() {
      const model = $("model").value.trim();
      let note = fetchNote;
      if (!note && fetched && model && !fetched.includes(model)) note = t("modelNotListed");
      $("model-note").textContent = note;
    }

    // Keeps the names the service lists, or none, with the note to show when there are none.
    function setFetched(names, note) {
      fetched = names && names.length ? names : null;
      fetchNote = fetched ? "" : note || "";
      showPick();
      showNote();
    }

    // Asks the shell for the service's models once the key is known to be saved (or not needed).
    // The shell uses the saved key itself; the page never has it.
    function scheduleFetch(keyState) {
      clearTimeout(fetchTimer);
      const id = ++fetchId;
      const announce = announceModels;
      announceModels = false;
      // Without a list to ask for, or a key to ask with, the suggestions are all there is; say why.
      if (current && current.lists_models === false) {
        setFetched(null, t("modelsNotListed"));
        return;
      }
      if (keyState === "missing") {
        setFetched(null, t("modelsNeedKey"));
        return;
      }
      if (keyState === "error") {
        setFetched(null);
        return;
      }
      fetchTimer = setTimeout(async () => {
        try {
          const { provider, base_url } = values();
          const result = await call("list_models", { provider, base_url });
          if (id !== fetchId) return;
          setFetched(result.models, "");
          if (announce && fetched && $("status").textContent === t("keyStored")) {
            setStatus(t("modelsFetched").replace("{n}", String(fetched.length)), "ok");
          }
        } catch (error) {
          if (id !== fetchId) return;
          setFetched(null, t("modelsFailed").replace("{reason}", String(error.message || error)));
        }
      }, 400);
    }
    keyListener = scheduleFetch;

    // Shows what a service or an API format stands for. An address or model that is not given is
    // shown as the provider's default, so that the fields always hold the values that are used.
    // The details (API format and address) are open for "Other" and closed for a known service.
    function fill(baseUrl, model, models, preset) {
      clearTimeout(fetchTimer);
      ++fetchId;
      $("base-url").value = baseUrl || defaults.base_url;
      $("model").value = model ?? defaults.model;
      current = preset;
      suggested = models;
      setFetched(null);
      refreshKeyStatus();
    }

    function choose() {
      const preset = presets.find((item) => item.id === $("service").value);
      if (preset) fill(preset.base_url, preset.models[0], preset.models, preset);
      else fill($("base-url").value.trim(), "", [], null);
    }

    function show(state) {
      presets = state.presets.filter((item) => !item.sign_in);
      defaults = state.defaults.openai;
      const select = $("service");
      select.replaceChildren();
      for (const preset of presets) {
        const option = document.createElement("option");
        option.value = preset.id;
        option.textContent = preset.name;
        select.append(option);
      }
      const other = document.createElement("option");
      other.value = OTHER;
      other.textContent = t("serviceOther");
      select.append(other);

      if (state.provider === "chatgpt" && presets.length) {
        const first = presets[0];
        select.value = first.id;
        fill(first.base_url, first.models[0], first.models, first);
        return;
      }
      const saved = state.endpoints[state.provider] || {};
      const base = saved.base_url || state.defaults[state.provider].base_url;
      const preset = presets.find((item) => trimSlash(item.base_url) === trimSlash(base));
      select.value = preset ? preset.id : OTHER;
      const model = saved.model || (["gemini", "openrouter"].includes(preset?.id) ? preset.models[0] : undefined);
      fill(base, model ?? preset?.models[0], preset ? preset.models : [], preset || null);
    }

    function bind() {
      $("service").addEventListener("change", choose);
      $("base-url").addEventListener("input", refreshKeyStatus);
      $("model").addEventListener("input", showNote);
      $("model-toggle").addEventListener("click", () => {
        const open = $("model-pick").hidden;
        $("model-pick").hidden = !open;
        $("model-toggle").setAttribute("aria-expanded", String(open));
      });
      $("model-pick").addEventListener("click", (event) => {
        const item = event.target.closest("button");
        if (!item) return;
        $("model").value = item.dataset.value;
        closePick();
        showNote();
        $("model").focus();
      });
      document.addEventListener("click", (event) => {
        if (!event.target.closest(".combo")) closePick();
      });
      document.addEventListener("keydown", (event) => {
        if (event.key === "Escape") closePick();
      });
    }

    // The values for the save command.
    const values = () => ({
      provider: current?.provider || "openai",
      base_url: $("base-url").value.trim(),
      model: $("model").value.trim(),
    });

    return { render, show, bind, values };
  })();

  // Editing the API form prepares that connection for Next. Signing in selects ChatGPT
  // and lets the user review the model before pressing Next.
  const ai = (() => {
    let mode = "chatgpt";
    let state = null;
    // Whether ChatGPT is signed in ("saved" or "missing"), or null until it has been looked up.
    let chatgptState = null;
    let chatgptRefresh = 0;
    let chatgptModels;
    // The state of the key of the API service ("saved", "missing", "not_needed", or "error").
    let keyState = null;
    let loggingIn = false;
    let loginFailed = false;
    let loginAttempt = 0;

    const changed = () => document.dispatchEvent(new CustomEvent("aichange"));

    function render(container) {
      container.replaceChildren(
        el(
          "div",
          { id: "gpt-panel", class: "gpt-panel" },
          el("h3", { "data-i18n": "browserLogin" }),
          el(
            "div",
            { class: "row tools" },
            el("button", { id: "gpt-login", type: "button", class: "primary", "data-i18n": "guideChatgptLogin" }),
            el("button", { id: "gpt-logout", type: "button", hidden: true, "data-i18n": "chatgptDisconnect" }),
            el("span", { id: "gpt-status", class: "badge none" }),
          ),
          el("p", { class: "hint", "data-i18n": "chatgptReturnHint" }),
          el(
            "div",
            { class: "field", id: "gpt-model-field", hidden: true },
            el("label", { for: "gpt-model", "data-i18n": "model" }),
            el("select", { id: "gpt-model" }),
            el("p", { id: "gpt-model-note", class: "hint", role: "status" }),
          ),
        ),
        el("p", { class: "connection-divider" }, el("span", { "data-i18n": "connectionOr" })),
        el(
          "div",
          { id: "other-services", class: "api-panel" },
          el("h3", { "data-i18n": "otherServicesTitle" }),
          el("div", { id: "service-form" }),
        ),
      );
      service.render($("service-form"));
    }

    const apiMode = () => mode === "api" || chatgptState !== "saved";

    function showLoginButton() {
      const key = loggingIn ? "browserLoginCancel" : chatgptState === "saved" ? "useChatgpt" : loginFailed ? "chatgptRetry" : "guideChatgptLogin";
      $("gpt-login").textContent = t(key);
      $("gpt-login").hidden = !loggingIn && chatgptState === "saved" && mode === "chatgpt";
    }

    async function refreshChatgpt(waitForModels = false) {
      const refresh = ++chatgptRefresh;
      let connection = "missing";
      try {
        const info = await call("api_key_status", { provider: "chatgpt", base_url: "" });
        connection = info.state;
      } catch (_) {}
      if (refresh !== chatgptRefresh) return;
      chatgptState = connection;
      const signedIn = chatgptState === "saved";
      if (!signedIn) $("other-services").hidden = false;
      $("gpt-status").className = "badge " + (signedIn ? "ok" : "none");
      $("gpt-status").textContent = signedIn ? t("keySignedIn") : "";
      $("gpt-logout").hidden = !signedIn;
      // The model is chosen after signing in.
      $("gpt-model-field").hidden = !signedIn;
      showLoginButton();
      $("gpt-model-note").textContent = "";
      changed();
      chatgptModels = signedIn ? refreshChatgptModels(refresh) : undefined;
      if (waitForModels) await chatgptModels;
    }

    async function refreshChatgptModels(refresh) {
      const note = $("gpt-model-note");
      try {
        const { models } = await call("list_models", { provider: "chatgpt", base_url: "" });
        if (refresh !== chatgptRefresh) return;
        if (models.length === 0) {
          note.textContent = t("chatgptModelsEmpty");
          return;
        }
        const saved = (state.endpoints.chatgpt || {}).model;
        const current = $("gpt-model").value;
        const defaultModel = state.defaults.chatgpt.model;
        const listed = models.some(({ id }) => id === current);
        const keep = listed || saved === current || current !== defaultModel;
        fillModels(models, keep ? current : models[0].id);
        note.textContent = keep && !listed ? t("modelNotListed") : "";
        changed();
      } catch (_) {
        if (refresh === chatgptRefresh) note.textContent = t("chatgptModelsFailed");
      }
    }

    // The shell opens the browser and waits; the page only shows that it waits.
    function useChatgpt() {
      mode = "chatgpt";
      showLoginButton();
      changed();
      $("gpt-model").focus();
    }

    async function login() {
      if (loggingIn) {
        loginAttempt++;
        loggingIn = false;
        showLoginButton();
        setStatus("", "");
        changed();
        call("cancel_browser_login").catch(() => {});
        return;
      }
      if (chatgptState === "saved") {
        useChatgpt();
        return;
      }
      const attempt = ++loginAttempt;
      loggingIn = true;
      loginFailed = false;
      showLoginButton();
      setStatus(t("browserLoginWaiting"), "");
      changed();
      try {
        await call("browser_login", { service: "chatgpt" });
        if (attempt !== loginAttempt) return;
        await refreshChatgpt(true);
        if (attempt !== loginAttempt) return;
        loggingIn = false;
        showLoginButton();
        changed();
        if (chatgptState === "saved") {
          useChatgpt();
          setStatus("", "");
        } else setStatus(t("loginNeededToContinue"), "error");
      } catch (error) {
        // A login that the user cancelled here has already reset the button and the status.
        if (attempt !== loginAttempt) return;
        loggingIn = false;
        loginFailed = true;
        fail(error);
        await refreshChatgpt();
      }
    }

    async function logout() {
      try {
        const result = await call("chatgpt_disconnect");
        setStatus(t(result && result.revoked ? "chatgptDisconnected" : "chatgptDisconnectedLocal"), "ok");
      } catch (error) {
        fail(error);
      }
      loginFailed = false;
      fillModels();
      await refreshChatgpt();
    }

    function fillModels(models, chosen) {
      const preset = state.presets.find((item) => item.sign_in);
      const choices = models ? [...models] : (preset?.models || []).map((id) => ({ id, display_name: id }));
      chosen ||= (state.endpoints.chatgpt || {}).model || state.defaults.chatgpt.model;
      // The ChatGPT fallback catalog includes older models. Use the same recommendation
      // set as the OpenAI API picker rather than treating every fallback model as recommended.
      const recommendedIds = state.presets.find((item) => item.id === "openai")?.models || [];
      const recommended = recommendedIds.map((id) => choices.find((choice) => choice.id === id)).filter(Boolean);
      const other = choices.filter(({ id }) => !recommendedIds.includes(id));
      if (!choices.some(({ id }) => id === chosen)) other.unshift({ id: chosen, display_name: chosen });
      const group = (key, items) => el("optgroup", { label: t(key) },
        ...items.map(({ id, display_name }) => el("option", { value: id }, display_name)));
      const groups = [];
      if (recommended.length) groups.push(group("modelPickRecommended", recommended));
      if (other.length) groups.push(group("modelPickAll", other));
      $("gpt-model").replaceChildren(...groups);
      $("gpt-model").value = chosen;
    }

    async function show(newState) {
      state = newState;
      fillModels();
      service.show(state);
      // The API form starts chosen for someone who already uses a key or a local model.
      mode = state.provider === "chatgpt" ? "chatgpt" : "api";
      changed();
      await refreshChatgpt();
    }

    function bind() {
      service.bind();
      document.addEventListener("keystate", (event) => {
        keyState = event.detail;
        changed();
      });
      const form = $("service-form");
      const prepareApi = () => {
        mode = "api";
        showLoginButton();
        changed();
      };
      form.addEventListener("input", prepareApi);
      form.addEventListener("change", prepareApi);
      $("model-pick").addEventListener("click", (event) => {
        if (event.target.closest("button")) prepareApi();
      });
      $("gpt-model").addEventListener("change", () => {
        const note = $("gpt-model-note");
        if (note.textContent === t("modelNotListed")) note.textContent = "";
        useChatgpt();
      });
      $("gpt-login").addEventListener("click", login);
      $("gpt-logout").addEventListener("click", () => guarded($("gpt-logout"), logout));
      $("save-key").addEventListener("click", () => {
        prepareApi();
        guarded($("save-key"), saveKey);
      });
      $("delete-key").addEventListener("click", () => guarded($("delete-key"), deleteKey));
    }

    return {
      render,
      show,
      bind,
      connected: () => !loggingIn && (!apiMode() || keyState === "saved" || keyState === "not_needed" ||
        (keyState === "missing" && Boolean($("api-key").value.trim()))),
      async accept() {
        mode = apiMode() ? "api" : "chatgpt";
        if (mode === "chatgpt") await chatgptModels;
        const key = mode === "api" && keyState !== "not_needed" ? $("api-key").value : "";
        await call("verify_connection", { ...values(), ...(key.trim() ? { key } : {}) });
        if (key.trim()) {
          $("api-key").value = "";
          refreshKeyStatus();
        }
      },
      // The connection as the values of the save command.
      values,
    };

    function values() {
      return mode === "chatgpt" ? { provider: "chatgpt", model: $("gpt-model").value } : service.values();
    }
  })();

  // MEMORY.md. The editor shows the file (when there is one), and saving replaces the file with
  // what is in the editor. An AI's answer is pasted into the editor and can be edited first.
  let memoryDirty = false;
  // How much of MEMORY.md is used depends on the language it is written in. The shell sends the
  // limits; the language is judged here by script, in the same way as Language::detect in the core,
  // so that the count follows what is typed.
  let memoryLimits = { en: 4000, ja: 2000, zh: 2000, ko: 2500 };

  function memoryLimitFor(text) {
    const sample = text.slice(0, 8000);
    if (/[぀-ヿㇰ-ㇿｦ-ﾟ]/.test(sample)) return memoryLimits.ja;
    const hangul = (sample.match(/[가-힯ᄀ-ᇿ㄰-㆏]/g) || []).length;
    const han = (sample.match(/[一-鿿㐀-䶿豈-﫿]/g) || []).length;
    if (hangul > 0 && hangul >= han) return memoryLimits.ko;
    if (han > 0) return memoryLimits.zh;
    return memoryLimits.en;
  }

  function showMemoryCount() {
    const count = $("memory-count");
    const text = $("memory-text").value;
    const n = text.length;
    const limit = memoryLimitFor(text);
    count.textContent = t("memoryCount").replace("{n}", String(n)).replace("{limit}", String(limit));
    count.className = n > limit ? "warn" : "";
  }

  // Shows the saved MEMORY.md in the editor. When it cannot be read (it is not text), the editor is
  // turned off, so that saving cannot replace a file that was never shown.
  async function loadMemory() {
    try {
      const result = await call("read_memory");
      if (result.limits) memoryLimits = result.limits;
      $("memory-text").value = result.text;
    } catch (error) {
      $("memory-text").disabled = true;
      fail(error);
    }
    memoryDirty = false;
    showMemoryCount();
  }

  async function saveMemory() {
    const result = await call("save_memory", { text: $("memory-text").value });
    // The shell may have changed the text (a code block around all of it is removed).
    $("memory-text").value = result.text;
    memoryDirty = false;
    showMemoryCount();
    const note = result.over_limit ? " " + t("memoryOverLimit").replace("{limit}", String(result.limit)) : "";
    setStatus(t(result.text ? "memorySaved" : "memoryCleared") + note, result.over_limit ? "warn" : "ok");
  }

  // Saves the editor if it was changed and not saved, for the buttons that leave the page.
  async function saveMemoryIfDirty() {
    if (memoryDirty) await saveMemory();
  }

  // Copies the text of a text area: the prompt that asks an AI to write the memory, or the memory.
  async function copyText(prompt, doneKey) {
    const text = prompt.value;
    let copied = false;
    try {
      await navigator.clipboard.writeText(text);
      copied = true;
    } catch (_) {
      // The clipboard API may be refused; selecting the text and copying works without it.
      if (prompt.select) {
        prompt.focus();
        prompt.select();
      } else {
        const range = document.createRange();
        range.selectNodeContents(prompt);
        const selection = window.getSelection();
        selection.removeAllRanges();
        selection.addRange(range);
      }
      copied = document.execCommand("copy");
    }
    setStatus(t(copied ? doneKey : "copyFailed"), copied ? "ok" : "error");
  }

  // Connects the memory editor and the prompt copy button.
  function bindMemoryTools(guard) {
    $("memory-text").addEventListener("input", () => {
      memoryDirty = true;
      showMemoryCount();
    });
    $("copy-prompt").addEventListener("click", () => guard($("copy-prompt"), () => copyText($("memory-prompt"), "promptCopied")));
  }

  async function guarded(button, action) {
    button.disabled = true;
    try {
      await action();
    } catch (error) {
      fail(error);
    } finally {
      button.disabled = false;
    }
  }

  window.Tsuzuki = { $, call, t, setPlatform, setLanguage, applyStrings, setStatus, fail, refreshKeyStatus, saveKey, service, ai, bindMemoryTools, loadMemory, saveMemoryIfDirty, guarded };
})();
