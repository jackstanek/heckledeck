(() => {
    const { node, render } = window.Heckledeck;
    const content = document.getElementById("replay-content");
    const embedded = document.getElementById("round-data");
    const id = location.pathname.split("/").filter(Boolean)[1];
    const time = ms => `${Math.floor(ms / 60_000)}:${String(Math.floor((ms / 1_000) % 60)).padStart(2, "0")}`;
    const rate = (n, total) => total ? `${Math.round(100 * n / total)}%` : "—";

    function link(text, href, className) {
        const a = node("a", text, className);
        a.href = href;
        return a;
    }

    async function request(url, options) {
        const result = await fetch(url, options);
        if (!result.ok) throw new Error(await result.text());
        return result.json();
    }

    function median(values) {
        if (!values.length) return null;
        values.sort((a, b) => a - b);
        const i = Math.floor(values.length / 2);
        return values.length % 2 ? values[i] : (values[i - 1] + values[i]) / 2;
    }

    function showRound(deck) {
        const header = node("header", null, "replay-heading");
        header.append(node("p", "ROUND REPLAY", "eyebrow"), node("h1", deck.topic.title),
            node("p", [deck.settings.presenter_name, deck.topic.presenter_role].filter(Boolean).join(" · ")));
        if (!embedded) header.append(link("Download standalone HTML ↓", `/replay/${encodeURIComponent(id)}/export`, "outline"));
        const slides = deck.slides.filter(s => ["audience", "content"].includes(s.stage));
        const stale = slides.map(s => s.staleness_ms).filter(v => v != null);
        const click = median((deck.metrics?.click_to_display_ms ?? []).map(v => v.ms));
        const attempts = deck.metrics?.attempts;
        const stat = (label, value) => {
            const entry = node("div");
            entry.append(node("dt", label), node("dd", value));
            return entry;
        };
        const stats = node("dl", null, "replay-metrics");
        stats.append(
            stat("Fallbacks", rate(slides.filter(s => s.fallback).length, slides.length)),
            stat("Claim / setup references", rate(slides.filter(s => s.slide.targets.length || s.slide.pays_off != null).length, slides.length)),
            stat("Freshness (median)", stale.length ? `${(median(stale) / 1_000).toFixed(1)} s` : "—"),
            stat("Click to display (median)", click == null ? "—" : `${Math.round(click)} ms`),
            stat("Schema failures", rate(deck.metrics?.invalid_attempts, attempts)),
            stat("API cost (est.)", deck.metrics?.estimated_api_cost_usd == null ? "—" : `$${deck.metrics.estimated_api_cost_usd.toFixed(3)}`),
        );
        content.replaceChildren(header, stats);
        if (!deck.slides.length) content.append(node("p", "No slides were shown for this round yet."));
        for (const shown of deck.slides) {
            const row = node("section", null, "replay-row");
            row.id = `slide-${shown.index}`;
            row.append(render(shown, deck.settings, deck.topic));
            const speech = node("div", null, "replay-speech");
            const meta = node("div", null, "replay-meta");
            meta.append(link(`${time(shown.shown_at_ms)} / ${shown.stage === "content" ? `SLIDE ${shown.index}` : shown.stage.toUpperCase()}`,
                `#slide-${shown.index}`, "eyebrow"));
            const laugh = node("button", "Got a laugh", "outline");
            const tagged = deck.laughs?.includes(shown.index) ?? false;
            if (!embedded) {
                laugh.setAttribute("aria-pressed", tagged);
                laugh.onclick = async () => {
                    laugh.disabled = true;
                    const next = laugh.getAttribute("aria-pressed") !== "true";
                    try {
                        await request(`/api/rounds/${encodeURIComponent(id)}/laugh`, {
                            method: "POST", headers: { "Content-Type": "application/json" },
                            body: JSON.stringify({ index: shown.index, laughed: next }),
                        });
                        laugh.setAttribute("aria-pressed", next);
                        laugh.title = "";
                    } catch {
                        laugh.title = "Could not save. Click again to retry.";
                        laugh.focus();
                    } finally {
                        laugh.disabled = false;
                    }
                };
                meta.append(laugh);
            } else if (tagged) meta.append(node("span", "Got a laugh", "laugh-label"));
            speech.append(meta, node("h2", "What was said"));
            const segments = deck.transcript.filter(s => s.slide_index === shown.index);
            if (!segments.length) speech.append(node("p", "No transcript for this slide.", "hint"));
            for (const segment of segments) {
                const p = node("p");
                p.append(node("time", time(segment.t_start_ms)), document.createTextNode(segment.text));
                speech.append(p);
            }
            row.append(speech);
            content.append(row);
        }
    }

    async function showList() {
        const rounds = await request("/api/rounds");
        content.replaceChildren(node("p", "THE ARCHIVE", "eyebrow"), node("h1", "Past rounds"));
        if (!rounds.length) content.append(node("p", "Your rounds will show up here after you prepare a deck."));
        const list = node("ul", null, "round-list");
        for (const round of rounds) {
            const item = node("li");
            item.append(link(round.title, `/replay/${encodeURIComponent(round.id)}`),
                node("span", [round.presenter, `${round.slide_count} shown`, round.completed ? null : "In progress"].filter(Boolean).join(" · ")));
            list.append(item);
        }
        content.append(list);
    }

    async function start() {
        try {
            if (embedded) showRound(JSON.parse(embedded.textContent));
            else if (id) showRound(await request(`/api/rounds/${encodeURIComponent(id)}`));
            else await showList();
        } catch (error) {
            content.replaceChildren(node("p", `Could not load replay: ${error.message}`));
        }
    }
    start();
})();
