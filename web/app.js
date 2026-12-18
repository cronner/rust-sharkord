// Thin browser front for sharkord-wasm.
// The Rust core (sharkord-core compiled to WebAssembly) owns the protocol
// state machine and client state. This file only does fetch/WebSocket and
// renders the JSON view.
(function () {
  "use strict";

  const $ = (id) => document.getElementById(id);
  let exports = null;
  let memory = null;
  let memoryView = null;
  let ws = null;
  let selectedChannel = null;
  const encoder = new TextEncoder();
  const decoder = new TextDecoder();

  function call(cmd, extra) {
    const input = Object.assign({ cmd }, extra || {});
    const bytes = encoder.encode(JSON.stringify(input));
    const ptr = exports.shark_alloc(bytes.length);
    new Uint8Array(memory.buffer, ptr, bytes.length).set(bytes);
    const resPtr = exports.shark_dispatch(ptr, bytes.length);
    const dv = new DataView(memory.buffer);
    const len = dv.getUint32(resPtr, true);
    const text = decoder.decode(new Uint8Array(memory.buffer, resPtr + 4, len));
    exports.shark_free_result(resPtr);
    return JSON.parse(text);
  }

  function showError(id, message) {
    const el = $(id);
    if (message) {
      el.textContent = message;
      el.hidden = false;
    } else {
      el.hidden = true;
    }
  }

  function closeSocket() {
    if (ws) {
      ws.onopen = null;
      ws.onmessage = null;
      ws.onclose = null;
      ws.onerror = null;
      try { ws.close(); } catch (_) {}
      ws = null;
    }
  }

  function openSocket(url, openFrames) {
    closeSocket();
    ws = new WebSocket(url);
    ws.onopen = () => {
      for (const frame of openFrames || []) {
        ws.send(frame);
      }
    };
    ws.onmessage = (event) => {
      if (typeof event.data !== "string") return;
      handle(call("ws_message", { text: event.data }));
    };
    ws.onclose = (event) => {
      const reason = event.reason || ("kode " + event.code);
      ws = null;
      handle(call("ws_closed", { reason }));
    };
    ws.onerror = () => {};
  }

  function handle(resp) {
    if (resp.ws_url) {
      openSocket(resp.ws_url, resp.send);
    } else if (resp.send && resp.send.length && ws && ws.readyState === WebSocket.OPEN) {
      for (const frame of resp.send) ws.send(frame);
    }

    const view = resp.view || {};
    let banner = resp.error || view.error || null;
    for (const ev of resp.events || []) {
      if (ev.type === "error") banner = ev.message;
    }

    const status = view.status || "idle";
    render(status, view, resp.send || [], banner);
  }

  function render(status, view, extraFrames, banner) {
    const loggedIn = status === "connected";
    $("login-view").hidden = loggedIn || status === "needs_password" || status === "connecting";
    $("password-view").hidden = status !== "needs_password";
    $("chat-view").hidden = !loggedIn;

    if (status === "connecting") {
      $("login-view").hidden = false;
      $("login-button").disabled = true;
      $("login-status").textContent = "Forbinder...";
      showError("login-error", null);
      return;
    }
    $("login-button").disabled = false;
    $("login-status").textContent = "";

    if (status === "needs_password") {
      showError("login-error", null);
      showError("password-error", null);
      $("server-password").focus();
      return;
    }

    if (!loggedIn) {
      showError("login-error", banner);
      return;
    }

    selectedChannel = view.selected_channel;
    renderChat(view, banner);
  }

  function renderChat(view, banner) {
    $("server-name").textContent = view.server_name || "Sharkord";
    showError("banner", banner);

    // Channels grouped by category, same ordering as the desktop client.
    const list = $("channel-list");
    list.textContent = "";
    const categories = view.categories || [];
    const channels = (view.channels || []).filter((c) => !c.isDm);
    const makeChannel = (ch) => {
      const btn = document.createElement("button");
      btn.type = "button";
      const kind = (ch.type || "").toLowerCase();
      if (kind === "text") {
        const unread = (view.unread && view.unread[String(ch.id)]) || 0;
        btn.className = "channel" + (view.selected_channel === ch.id ? " selected" : "") + (unread > 0 ? " unread" : "");
        btn.textContent = "# " + ch.name;
        if (unread > 0) {
          const badge = document.createElement("span");
          badge.className = "badge";
          badge.textContent = String(unread);
          btn.appendChild(badge);
        }
        btn.addEventListener("click", () => {
          if (selectedChannel === ch.id) return;
          selectedChannel = ch.id;
          handle(call("action", { action: "select_channel", channel_id: ch.id }));
        });
      } else if (kind === "voice") {
        btn.className = "channel voice";
        btn.textContent = "Stemme: " + ch.name;
        btn.disabled = true;
      } else {
        return;
      }
      list.appendChild(btn);
    };

    const seen = new Set();
    for (const cat of categories) {
      const inCat = channels.filter((c) => c.categoryId === cat.id);
      if (!inCat.length) continue;
      const title = document.createElement("div");
      title.className = "category";
      title.textContent = cat.name;
      list.appendChild(title);
      for (const ch of inCat) {
        seen.add(ch.id);
        makeChannel(ch);
      }
    }
    const rest = channels.filter((c) => !seen.has(c.id));
    if (rest.length) {
      const title = document.createElement("div");
      title.className = "category";
      title.textContent = "Andre";
      list.appendChild(title);
      for (const ch of rest) makeChannel(ch);
    }
    if (!list.children.length) {
      const empty = document.createElement("div");
      empty.className = "notice";
      empty.textContent = "Ingen kanaler";
      list.appendChild(empty);
    }

    // Channel header
    const current = channels.find((c) => c.id === view.selected_channel);
    $("channel-header").textContent = current ? "# " + current.name : "Vælg en tekstkanal";

    // Messages
    const box = $("messages");
    const atBottom = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
    box.textContent = "";
    if (view.messages_loading) {
      const n = document.createElement("div");
      n.className = "notice";
      n.textContent = "Henter beskeder...";
      box.appendChild(n);
    } else if (!view.messages || !view.messages.length) {
      if (view.selected_channel) {
        const n = document.createElement("div");
        n.className = "notice";
        n.textContent = "Ingen beskeder endnu.";
        box.appendChild(n);
      }
    } else {
      for (const m of view.messages) {
        const row = document.createElement("div");
        row.className = "message" + (m.user_id === view.own_user_id ? " own" : "");
        const time = document.createElement("span");
        time.className = "time";
        time.textContent = m.created_at ? new Date(m.created_at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" }) : "";
        const author = document.createElement("span");
        author.className = "author";
        author.textContent = (m.author || "Ukendt") + (m.user_id === view.own_user_id ? " (dig)" : "");
        const text = document.createElement("span");
        text.className = "text";
        text.textContent = m.text || (m.has_files ? "(vedhæftet fil)" : "");
        row.append(time, author, text);
        box.appendChild(row);
      }
    }
    if (atBottom || view.messages_loading) box.scrollTop = box.scrollHeight;

    // Members
    $("member-count").textContent = String((view.users || []).length);
    const members = $("member-list");
    members.textContent = "";
    for (const u of view.users || []) {
      const row = document.createElement("div");
      row.className = "member " + (u.online ? "online" : "offline");
      const dot = document.createElement("span");
      dot.className = "dot";
      const name = document.createElement("span");
      name.textContent = u.name + (u.own ? " (dig)" : "");
      row.append(dot, name);
      members.appendChild(row);
    }
  }

  async function onLogin(event) {
    event.preventDefault();
    showError("login-error", null);
    const identity = $("identity").value.trim();
    const password = $("password").value;
    if (!identity || !password) {
      showError("login-error", "Skriv både brugernavn og adgangskode.");
      return;
    }
    $("login-button").disabled = true;
    $("login-status").textContent = "Logger ind...";
    const prep = call("login_body", {
      base_url: $("base-url").value,
      identity,
      password,
      invite: $("invite").value,
    });
    try {
      const res = await fetch(prep.http.url, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(prep.http.body),
      });
      const text = await res.text();
      $("login-status").textContent = "";
      handle(call("login_result", { status: res.status, text }));
    } catch (err) {
      $("login-status").textContent = "";
      $("login-button").disabled = false;
      showError("login-error", "Kunne ikke få forbindelse til serveren: " + err);
    }
  }

  function onPassword(event) {
    event.preventDefault();
    const pw = $("server-password").value;
    if (!pw) return;
    $("server-password").value = "";
    showError("password-error", null);
    handle(call("use_password", { password: pw }));
  }

  function onComposer(event) {
    event.preventDefault();
    const input = $("message-input");
    const text = input.value;
    if (!text.trim()) return;
    input.value = "";
    handle(call("action", { action: "send_message", text }));
    input.focus();
  }

  function onDisconnect() {
    closeSocket();
    handle(call("action", { action: "disconnect" }));
    $("password").value = "";
  }

  async function boot() {
    try {
      const result = await WebAssembly.instantiateStreaming(fetch("sharkord_wasm.wasm"), {});
      exports = result.instance.exports;
      memory = exports.memory;
      call("new", { base_url: "http://localhost:4991" });
    } catch (err) {
      showError("login-error", "Kunne ikke indlæse WebAssembly-modulet: " + err);
      $("login-button").disabled = true;
      return;
    }
    $("login-form").addEventListener("submit", onLogin);
    $("password-form").addEventListener("submit", onPassword);
    $("composer").addEventListener("submit", onComposer);
    $("disconnect-button").addEventListener("click", onDisconnect);
    $("identity").focus();
  }

  boot();
})();
