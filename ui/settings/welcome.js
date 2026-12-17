// The first-run guide covers connection, memory, information sharing, and getting started.
// Windows combines the last two on one screen. The messages to the shell and the shared parts of
// the form are in common.js. What is typed stays in the page while the steps change.
(() => {
  "use strict";
  const { $, call, t, setPlatform, setLanguage, applyStrings, setStatus, fail, ai, bindMemoryTools, loadMemory, saveMemoryIfDirty, guarded } =
    window.Tsuzuki;
  const STEPS = ["step-1", "step-2", "step-consent", "step-3"];
  const CONSENT_STEP = STEPS.indexOf("step-consent");
  // The services the guide offers besides the ChatGPT sign-in; "Other" takes any OpenAI-compatible API.
  let stepButtons = [...document.querySelectorAll(".stepper button")];
  let state = null;
  let step = 0;
  let furthestStep = 0;
  let hadSavedMemory = false;
  let advancing = false;
  // The consent to send information to the AI service. On a Mac the shell keeps it, and the same
  // step has the permissions (Accessibility, Screen Recording) that let the program read it.
  let mac = false;
  let consentGiven = false;
  let accessTimer = 0;
  let permissionCheck = null;
  let permissionsGranted = false;

  function applyConsent() {
    $("ai-form").inert = false;
  }

  async function refreshAccess() {
    const granted = await call("platform_action", { name: "accessibility" }).catch(() => false) === true;
    $("access-state").className = "badge " + (granted ? "ok" : "none");
    $("access-state").textContent = granted ? t("accessGranted") : t("accessMissing");
    $("access-grant").hidden = granted;
    return granted;
  }

  async function refreshScreen() {
    const { granted = false, asked = false } = await call("platform_action", { name: "screen_recording" }).catch(() => ({}));
    $("screen-state").className = "badge " + (granted ? "ok" : "none");
    $("screen-state").textContent = granted ? t("screenGranted") : t("screenUnavailable");
    $("screen-grant").textContent = t(asked ? "screenOpenSettings" : "screenGrant");
    $("screen-grant").hidden = granted;
    return granted;
  }

  function refreshPermissions() {
    // Let System Settings finish updating permissions before reading them again.
    if (!document.hasFocus()) return Promise.resolve(false);
    permissionCheck ||= Promise.all([refreshAccess(), refreshScreen()]).then(([access, screen]) => {
      permissionsGranted = step === CONSENT_STEP && document.hasFocus() && access && screen;
      updateNavigation();
      return permissionsGranted;
    }).finally(() => { permissionCheck = null; });
    return permissionCheck;
  }

  function watchAccess(on) {
    clearInterval(accessTimer);
    permissionsGranted = false;
    if (on) {
      refreshPermissions();
      accessTimer = setInterval(refreshPermissions, 1000);
    }
  }

  function willSaveMemory() {
    return $("memory-text").value.trim() || (state?.welcomed && hadSavedMemory);
  }

  function updateNextLabel() {
    const label = step === CONSENT_STEP
      ? "agreeAndNext"
      : step === 1
        ? (willSaveMemory() ? "saveMemoryAndNext" : "skipMemory")
        : "next";
    $("next").textContent = t(label);
  }

  function canNavigate(target) {
    if (!state || advancing || target === step) return false;
    if (target < step) return true;
    if (mac && target > CONSENT_STEP && !permissionsGranted) return false;
    return target <= Math.max(step + 1, furthestStep) && (step !== 0 || ai.connected());
  }

  function updateNavigation() {
    $("next").disabled = !canNavigate(step + 1);
    $("permissions-required").hidden = !mac || step !== CONSENT_STEP || permissionsGranted;
    $("back").disabled = advancing;
    $("finish").disabled = advancing || (!mac && !$("sharing-consent").checked);
    stepButtons.forEach((button, index) => {
      button.disabled = !canNavigate(index);
    });
  }

  function fitWindowsFinalSpacing() {
    const panel = $("step-windows");
    if (panel.hidden) return;
    const viewport = panel.parentElement;
    panel.style.setProperty("--guide-room", "0px");
    const contentHeight = panel.lastElementChild.getBoundingClientRect().bottom - panel.getBoundingClientRect().top;
    const available = viewport.clientHeight - parseFloat(getComputedStyle(viewport).paddingBottom);
    // The largest spacing adds four vertical card paddings, one card gap, and three half-gaps.
    const room = Math.max(0, Math.min(6, (available - contentHeight - 2) / 6.5));
    panel.style.setProperty("--guide-room", room + "px");
  }

  function showStep(index) {
    step = index;
    $("sharing-consent").checked = false;
    $("chatgpt-memory-hint").hidden = step !== 1 || ai.values().provider !== "chatgpt";
    furthestStep = Math.max(furthestStep, step);
    STEPS.forEach((id, position) => {
      $(id).hidden = position !== step;
    });
    const last = step === STEPS.length - 1;
    const windowsFinal = !mac && last;
    document.body.classList.toggle("windows-final", windowsFinal);
    $("progress").textContent = t("stepOf")
      .replace("{n}", String(step + 1)).replace("{total}", String(STEPS.length));
    stepButtons.forEach((button, position) => {
      if (position === step) button.setAttribute("aria-current", "step");
      else button.removeAttribute("aria-current");
      button.parentElement.classList.toggle("done", position < step);
    });
    $("back").hidden = step === 0;
    $("next").hidden = last;
    $("finish-options").hidden = !last;
    $("finish").hidden = !last;
    watchAccess(mac && step === CONSENT_STEP);
    setStatus("", "");
    // The prompt can be edited on the second step only for the moment: every step starts it over.
    $("memory-prompt").value = t("memoryPrompt");
    // Moves the reading position of a screen reader and the keyboard to the new step.
    $($(STEPS[step]).getAttribute("aria-labelledby")).focus();
    document.querySelector(".content").scrollTop = 0;
    fitWindowsFinalSpacing();
    updateNextLabel();
    updateNavigation();
  }

  // The connection or memory is prepared when its step is left with "Next".
  async function next() {
    if (step === 0) {
      $("ai-form").inert = true;
      setStatus(t("verifyingConnection"), "");
      try {
        await ai.accept();
      } finally {
        $("ai-form").inert = false;
      }
      showStep(1);
      setStatus(t("connectionVerified"), "ok");
      return;
    }
    if (step === CONSENT_STEP) {
      if (mac && !await refreshPermissions()) return false;
      if (!consentGiven) {
        if (mac) await call("platform_action", { name: "set_consent", value: true });
        consentGiven = true;
      }
    }
    if (step === 1 && willSaveMemory()) {
      await saveMemoryIfDirty();
      hadSavedMemory = Boolean($("memory-text").value.trim());
    }
    showStep(Math.min(STEPS.length - 1, step + 1));
  }

  async function runNavigation(button, action) {
    advancing = true;
    updateNavigation();
    try {
      await guarded(button, action);
    } finally {
      advancing = false;
      updateNavigation();
    }
  }

  function navigate(target, button) {
    if (!canNavigate(target)) return;
    if (target < step) {
      showStep(target);
      return;
    }
    return runNavigation(button, async () => {
      while (step < target) {
        if (await next() === false) break;
      }
    });
  }

  // Saves the connection and marks setup complete.
  async function finish() {
    // Windows start is left alone when the box shows what is already set.
    if ($("autostart").checked !== state.autostart) await call("set_autostart", { enabled: $("autostart").checked });
    await call("save", {
      ...ai.values(),
      welcomed: true,
    });
    await call("close_window");
  }

  async function load() {
    state = await call("get_state");
    mac = Boolean(state.platform && state.platform.name === "macos");
    setPlatform(mac ? "macos" : "");
    setLanguage(state.language);
    consentGiven = Boolean(mac && state.platform.consent);
    const saved = mac && state.platform.screen_recording_resume;
    const resume = Boolean(saved && Object.hasOwn(state.defaults, saved.provider));
    if (resume) {
      state.provider = saved.provider;
      state.endpoints[saved.provider] = { base_url: saved.base_url, model: saved.model };
    }
    $("permissions").hidden = !mac;
    $("shared-data-title").hidden = !mac;
    $("autostart-hint").hidden = !mac;
    if (!mac) {
      $("autostart").removeAttribute("aria-describedby");
      STEPS.splice(CONSENT_STEP, 2, "step-windows");
      stepButtons.pop();
      $("ready-step-item").hidden = true;
      $("finish").dataset.i18n = "agreeAndFinish";
      const finalStepButton = $("consent-step-button");
      finalStepButton.setAttribute("aria-controls", "step-windows");
      finalStepButton.querySelector("[data-i18n]").dataset.i18n = "stepNameReady";
      new ResizeObserver(fitWindowsFinalSpacing).observe($("step-windows").parentElement);
      new MutationObserver(fitWindowsFinalSpacing).observe(document.documentElement, {
        attributes: true,
        attributeFilter: ["lang"],
      });
      document.querySelectorAll("[data-tray-src]").forEach((element) => {
        element.setAttribute(element.tagName === "SOURCE" ? "srcset" : "src", element.dataset.traySrc);
      });
    }
    applyStrings();
    if (mac) {
      $("access-description").textContent = t("accessBody").replace("{pane}", () => state.platform.accessibility_settings_pane);
    }
    setStatus(t("loading"), "");
    // The first time, the program starts with Windows; reopening the guide shows what is set.
    $("autostart").checked = state.welcomed ? state.autostart : true;
    await loadMemory();
    hadSavedMemory = Boolean($("memory-text").value.trim());
    advancing = resume;
    showStep(0);
    const connection = ai.show(state);
    applyConsent();
    updateNavigation();
    try {
      await connection;
      if (resume) {
        if (saved.provider === "chatgpt") {
          if (ai.connected()) showStep(CONSENT_STEP);
        } else {
          const { state: keyState } = await call("api_key_status", {
            provider: saved.provider,
            base_url: saved.base_url,
          }).catch(() => ({}));
          if (keyState === "saved" || keyState === "not_needed") showStep(CONSENT_STEP);
        }
      }
    } finally {
      advancing = false;
      updateNavigation();
    }
  }

  function bind() {
    ai.render($("ai-form"));
    ai.bind();
    document.addEventListener("aichange", updateNavigation);
    window.addEventListener("blur", () => {
      if (!mac || step !== CONSENT_STEP) return;
      permissionsGranted = false;
      updateNavigation();
    });
    window.addEventListener("focus", () => {
      if (mac && step === CONSENT_STEP) refreshPermissions();
    });
    bindMemoryTools(guarded);
    $("access-grant").addEventListener("click", () => guarded($("access-grant"), () => call("platform_action", { name: "request_accessibility" })));
    $("screen-grant").addEventListener("click", () => guarded($("screen-grant"), () =>
      call("platform_action", { name: "request_screen_recording", connection: ai.values() })));
    $("memory-text").addEventListener("input", updateNextLabel);
    $("restore-prompt").addEventListener("click", () => {
      $("memory-prompt").value = t("memoryPrompt");
    });
    document.querySelectorAll(".stepper button").forEach((button) => {
      button.addEventListener("click", () => navigate(stepButtons.indexOf(button), button));
    });
    $("back").addEventListener("click", () => navigate(step - 1, $("back")));
    $("next").addEventListener("click", () => navigate(step + 1, $("next")));
    $("sharing-consent").addEventListener("change", updateNavigation);
    $("finish").addEventListener("click", () => runNavigation($("finish"), finish));
  }

  bind();
  setLanguage(navigator.language);
  applyStrings();
  setStatus(t("loading"), "");
  load().catch(fail);
})();
