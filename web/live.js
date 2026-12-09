(() => {
    const { node, render } = window.Heckledeck;
    const $ = id => document.getElementById(id);
    const keyActions = { ArrowRight: "advance", PageDown: "advance", " ": "advance", b: "blackout", r: "regenerate", Escape: "end" };
    let socket, state, slideKey, connectionTimer, errorTimer;
    let debug = false;
    let nextClick = 0;
    const clicks = new Map();

    function send(action, data = {}) {
        if (!socket || socket.readyState !== WebSocket.OPEN) {
            showError("Waiting for the game server.");
            return false;
        }
        socket.send(JSON.stringify({ action, ...data }));
        return true;
    }

    function advance() {
        if (state?.screen !== "playing" || state.blackout) return;
        const now = performance.now();
        const nowId = `${Date.now()}-${++nextClick}`;
        for (const [id, time] of clicks) if (now - time > 30_000) clicks.delete(id);
        if (send("advance", { click: nowId })) clicks.set(nowId, now);
    }

    function showError(text) {
        $("error").textContent = text;
        $("error").hidden = false;
        clearTimeout(errorTimer);
        errorTimer = setTimeout(() => { $("error").hidden = true; }, 5000);
    }

    function connect() {
        $("connection").textContent = "CONNECTING";
        socket = new WebSocket(`${location.protocol === "https:" ? "wss:" : "ws:"}//${location.host}/ws`);
        socket.onopen = () => {
            clearTimeout(connectionTimer);
            $("connection").textContent = "CONNECTED";
        };
        socket.onmessage = event => {
            const message = JSON.parse(event.data);
            if (message.type === "state") update(message.state);
            if (message.type === "error") showError(message.message);
        };
        socket.onclose = () => {
            $("connection").textContent = "RECONNECTING";
            if (state?.screen === "playing") showError("Connection lost. Reconnecting…");
            connectionTimer = setTimeout(connect, 800);
        };
    }

    function update(next) {
        state = next;
        const playing = next.screen === "playing" || next.screen === "closed";
        $("lobby").hidden = playing;
        $("projector").hidden = !playing;
        $("settings").hidden = next.screen !== "setup";
        $("ready").hidden = !["preparing", "ready"].includes(next.screen);
        $("reveal").hidden = next.screen !== "ready";
        $("cancel").hidden = next.screen !== "ready";
        $("ready-title").textContent = next.screen === "ready" ? "Your deck is ready." : "Preparing the deck…";
        $("ready-copy").textContent = next.screen === "ready"
            ? "Put the presenter in front of the screen, then reveal the title."
            : "The title and opening slides are coming together.";
        $("setup-status").textContent = `${next.offline ? "Local demo · " : "API models · "}${next.microphone}`;
        $("record-option").hidden = !next.microphone.startsWith("Mic ready");
        $("blackout").hidden = !next.blackout;
        $("wrap").hidden = next.screen !== "closed";
        if (next.screen === "closed") $("replay-link").href = `/replay/${encodeURIComponent(next.round_id)}`;
        const nextKey = next.current ? `${next.round_id}:${next.current.index}` : null;
        if (nextKey !== slideKey) {
            slideKey = nextKey;
            $("slide").replaceChildren(...(next.current ? [render(next.current, next.settings, next.topic)] : []));
            const clickTime = clicks.get(next.click);
            if (clickTime != null) {
                clicks.delete(next.click);
                // Sample after a paint opportunity rather than right after the DOM update.
                requestAnimationFrame(() => requestAnimationFrame(() => send("displayed", {
                    round_id: next.round_id, index: next.current.index, click: next.click,
                    ms: performance.now() - clickTime,
                })));
            }
        }
        updateDebug();
    }

    function ms(time) {
        return time == null ? "—" : `${Math.round(time)} ms`;
    }

    function updateDebug() {
        $("debug").hidden = !debug || !state?.current || state.blackout;
        if ($("debug").hidden) return;
        const d = state.debug;
        $("debug-status").textContent = [
            `${state.microphone}${state.blackout ? " · paused" : ""}`,
            `Time ${Math.floor(state.elapsed_ms / 1000)} s / ~270 s · dwell ≥ ${state.min_dwell_ms / 1000} s`,
            `Trap ${state.current.slide.trap} → ${d.next_trap ?? "—"}${state.current.fallback ? " · FALLBACK" : ""}`,
            `Candidate ${d.candidate_ready ? "ready" : "empty"}${d.generating ? " · generating" : ""}${d.dirty ? " · refresh queued" : ""}`,
            `Staleness ${ms(state.current.staleness_ms)} · click ${ms(d.last_click_ms)}`,
            `ASR ${ms(d.speech_ms)} · claims ${ms(d.extraction_ms)} · slides ${ms(d.generation_ms)}`,
            d.last_error,
        ].filter(Boolean).join("\n");
        $("transcript-tail").replaceChildren(...d.transcript.map(s => node("li", `${s.slide_index} / ${s.text}`)));
        $("speech").disabled = state.blackout || state.screen !== "playing";
    }

    $("settings").addEventListener("submit", event => {
        event.preventDefault();
        const settings = Object.fromEntries(new FormData(event.currentTarget));
        settings.length = Number(settings.length);
        settings.record_audio = !$("record-option").hidden && $("record-audio").checked;
        send("prepare", { settings });
    });
    $("transcript").addEventListener("submit", event => {
        event.preventDefault();
        const field = $("speech");
        if (field.value.trim() && send("transcript", { text: field.value })) field.value = "";
    });
    $("reveal").onclick = () => { $("reveal").blur(); send("reveal"); };
    $("cancel").onclick = $("reset").onclick = () => send("reset");
    $("fullscreen").onclick = () => {
        const request = document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen();
        request.catch(() => showError("Fullscreen is unavailable in this browser window."));
    };
    document.querySelectorAll("[data-action]").forEach(button => {
        button.onclick = () => button.dataset.action === "advance" ? advance() : send(button.dataset.action);
    });
    document.addEventListener("keydown", event => {
        if (event.repeat || event.metaKey || event.ctrlKey || event.altKey
            || event.target instanceof Element && event.target.closest("input, textarea, select, [contenteditable=true]")) return;
        const key = event.key.length === 1 ? event.key.toLowerCase() : event.key;
        if (key === "d" && state?.current) {
            event.preventDefault();
            debug = !debug;
            updateDebug();
        } else if (state?.screen === "playing" && (keyActions[key] || key === "ArrowLeft")) {
            event.preventDefault();
            if (keyActions[key] === "advance") advance();
            else if (keyActions[key]) send(keyActions[key]);
        }
    });
    connect();
})();
