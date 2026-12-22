// A stand-in for the Tauri runtime, injected before the page's scripts by the
// screen tests. It answers the app's commands from `window.__FAKE__`
// (snapshot + settings set by each test), applies settings changes the
// simple way the real backend does, and records every call in
// `window.__calls` so tests can check what the page asked for.
// The real backend's rules (default names, sync...) are tested in Rust and
// end to end (tests/e2e); here only the page is under test.
(() => {
  const fake = (window.__FAKE__ = window.__FAKE__ || {});
  const calls = (window.__calls = []);
  const listeners = {};
  const clone = (v) => JSON.parse(JSON.stringify(v));

  window.__emit = (name, payload) => (listeners[name] || []).forEach((f) => f({ payload }));

  const settingsChanged = () => setTimeout(() => window.__emit("settings-changed"), 0);

  const commands = {
    get_snapshot: () => clone(fake.snapshot),
    app_info: () => clone(fake.info || { name: "TKN View", dev: false, paused: false }),
    set_paused_cmd: ({ paused }) => {
      fake.info = { ...(fake.info || { name: "TKN View", dev: false }), paused };
      setTimeout(() => window.__emit("app-info", clone(fake.info)), 0);
    },
    get_update: () => clone(fake.update || { current: "0.1.0", enabled: true, checked_at: null }),
    check_update: () => {
      fake.update = { ...(fake.update || { current: "0.1.0", enabled: true }), ...(fake.updateFound || {}), checked_at: Date.now() };
      return clone(fake.update);
    },
    install_update: () => {
      fake.update = { ...fake.update, installing: true };
      setTimeout(() => window.__emit("update", clone(fake.update)), 0);
    },
    refresh_now: () => null,
    quit: () => null,
    set_pinned: () => null,
    open_settings: () => null,
    open_stats: () => null,
    report_outline: () => {
      if (fake.outlineError) throw fake.outlineError;
      return clone(fake.outline || { projects: [{ id: "p1", label: "app", account: null }, { id: "p2", label: "web", account: null }], weeks: 2, before: true, replies: 40 });
    },
    export_report: async ({ request }) => {
      if (fake.exportDelay) await new Promise((r) => setTimeout(r, fake.exportDelay));
      if (fake.exportError) throw fake.exportError;
      if (fake.exportCancel) return null;
      return { name: `TKN View report.${request.format}`, print_window: !!fake.printWindow };
    },
    show_export: () => null,
    report_data: () => {
      if (!fake.report) throw "No report is being made";
      return clone(fake.report);
    },
    report_drawn: () => null,
    get_stats: async ({ range }) => {
      if (fake.statsDelayMs && fake.statsDelayMs[range]) await new Promise((r) => setTimeout(r, fake.statsDelayMs[range]));
      if (fake.statsError) throw fake.statsError;
      const byRange = fake.statsByRange || {};
      return clone(byRange[range] || fake.stats);
    },
    get_settings: () => clone(fake.settings),
    get_connections: () => clone(fake.connections),
    set_connection: ({ tool, dir, on }) => {
      const c = fake.connections.connections.find((x) => x.tool === tool && x.dir === dir);
      if (!c) throw "Unknown connection";
      if (fake.connectError) throw fake.connectError;
      c.state = on ? "connected" : "missing";
      return on ? "Connected (backup: settings.json.bak-1)" : "Disconnected";
    },
    update_account: async ({ id, label, share, hidden }) => {
      if (share !== undefined && fake.slowShareMs) await new Promise((r) => setTimeout(r, fake.slowShareMs));
      const a = fake.settings.accounts.find((x) => x.id === id);
      if (!a) throw "account not found";
      if (fake.failSaves) throw fake.failSaves;
      if (label !== undefined && label.includes("@")) throw 'Names can\'t contain "@" (keeps e-mail addresses off the relay)';
      if (label !== undefined) a.label = label.trim().slice(0, fake.settings.max_label) || "Default";
      if (share !== undefined) a.share = share;
      if (hidden !== undefined) a.hidden = hidden;
      settingsChanged();
    },
    set_order: ({ ids }) => {
      fake.settings.accounts.sort((x, y) => ids.indexOf(x.id) - ids.indexOf(y.id));
      settingsChanged();
    },
    set_menu_bar_account: ({ account }) => Object.assign(fake.settings, { menu_bar_account: account }),
    set_spend_limit: ({ account, limit }) => {
      fake.settings.spend_limits = { ...(fake.settings.spend_limits || {}) };
      if (limit) fake.settings.spend_limits[account] = limit;
      else delete fake.settings.spend_limits[account];
    },
    set_model_titles: ({ on }) => Object.assign(fake.settings, { model_titles: on }),
    set_extra_display: ({ mode }) => {
      if (!["money", "percent", "tokens"].includes(mode)) throw "Choose money, percent or tokens";
      fake.settings.extra_display = mode;
    },
    set_sync: ({ names, order, titles }) => Object.assign(fake.settings, { sync_names: names, sync_order: order, sync_titles: titles }),
    set_device_name: ({ name }) => {
      if (name.includes("@")) throw 'Names can\'t contain "@" (keeps e-mail addresses off the relay)';
      fake.settings.device_name = name.trim();
    },
    add_config_dir: ({ path }) => {
      if (!path.trim()) throw "Type or paste a folder";
      if (fake.missingDirs && fake.missingDirs.includes(path.trim())) throw "That folder doesn't exist";
      fake.settings.claude_config_dirs.push(path.trim());
    },
    sync_setup: ({ method, where }) => {
      if (fake.syncError) throw fake.syncError;
      Object.assign(fake.settings.sync, { method, where, computers: [{ name: fake.settings.device_name || "This computer", me: true, seen_at: null }] });
      fake.settings.relay_on = true;
      settingsChanged();
    },
    sync_join: ({ method, where, code }) => {
      if (fake.syncError) throw fake.syncError;
      Object.assign(fake.settings.sync, { method, where, computers: [{ name: "This computer", me: true, seen_at: null }] });
      settingsChanged();
    },
    open_sync_guide: () => null,
    save_relay_files: () => {
      if (fake.saveError) throw fake.saveError;
      return "C:\\Users\\me\\Downloads\\TKN View sync server";
    },
    open_guide_link: () => null,
    guide_info: () => clone(fake.guideInfo || { exe: "C:\\Users\\me\\AppData\\Local\\TKN View\\tknview.exe", folder: "C:\\Users\\me\\Downloads\\TKN View sync server", windows: true }),
    open_feedback: () => null,
    open_issues: () => null,
    feedback_info: () => clone(fake.feedbackInfo || { available: true, max_message: 5000, details: "App: TKN View 0.1.4\nSystem: Windows x86_64\nAccounts: 1 Claude, 1 Codex (0 from other computers)" }),
    send_feedback: async () => {
      if (fake.sendDelay) await new Promise((r) => setTimeout(r, fake.sendDelay));
      if (fake.sendError) throw fake.sendError;
      return 7;
    },
    choose_folder: () => fake.chosenFolder ?? null,
    sync_pair: () => ({ code: "7Q4M-K2XP-9RWD", expires_in: 600 }),
    sync_unpair: () => null,
    sync_join_cancel: () => null,
    sync_pair_status: () => (fake.pairStatuses && fake.pairStatuses.length ? fake.pairStatuses.shift() : "waiting"),
    sync_stop: () => {
      Object.assign(fake.settings.sync, { method: null, where: "", computers: [] });
      fake.settings.relay_on = false;
      settingsChanged();
    },
    remove_config_dir: ({ path }) => {
      fake.settings.claude_config_dirs = fake.settings.claude_config_dirs.filter((d) => d !== path);
    },
  };

  const win = {};
  for (const m of ["setSize", "show", "hide", "setFocus", "close", "startDragging"]) {
    win[m] = (...args) => {
      calls.push({ cmd: `window.${m}`, args: clone(args) });
      return Promise.resolve();
    };
  }

  window.__TAURI__ = {
    core: {
      invoke: async (cmd, args = {}) => {
        calls.push({ cmd, args: clone(args) });
        if (!commands[cmd]) throw `unknown command ${cmd}`;
        return commands[cmd](args);
      },
    },
    event: {
      listen: async (name, f) => {
        (listeners[name] = listeners[name] || []).push(f);
        return () => {};
      },
    },
    window: { getCurrentWindow: () => win },
    dpi: {
      LogicalSize: class {
        constructor(width, height) {
          Object.assign(this, { width, height });
        }
      },
    },
  };
})();
