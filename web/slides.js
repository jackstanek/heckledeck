(() => {
    const themes = {
        consulting: ["STRATEGY & ADVISORY", "CONFIDENTIAL · DISCUSSION MATERIALS"],
        startup: ["VENTURE STUDIO", "FORWARD-LOOKING STATEMENTS"],
        academic: ["INSTITUTE FOR APPLIED SPECULATION", "WORKING PAPER · DO NOT CITE"],
        government: ["OFFICE OF SPECIAL PROJECTS", "UNCLASSIFIED"],
    };
    const colors = ["#4268a8", "#d78651", "#217f76", "#ab6182", "#7f70af", "#ae9c3d",
        "#3294a8", "#ac6349", "#5b7c46", "#cf6870", "#637485", "#a3856c"];

    function node(tag, text, className) {
        const element = document.createElement(tag);
        if (text != null) element.textContent = text;
        if (className) element.className = className;
        return element;
    }

    function list(items, ordered = false) {
        const element = node(ordered ? "ol" : "ul", null, "slide-list");
        for (const item of items) element.append(node("li", item));
        return element;
    }

    function figure(content, credit, tag = "blockquote") {
        const element = node("figure", null, "slide-quote");
        element.append(node(tag, content), node("figcaption", credit));
        return element;
    }

    function svgElement(name, attributes = {}, text) {
        const element = document.createElementNS("http://www.w3.org/2000/svg", name);
        for (const [key, value] of Object.entries(attributes)) element.setAttribute(key, value);
        if (text != null) element.textContent = text;
        return element;
    }

    const number = new Intl.NumberFormat("en", { maximumSignificantDigits: 3, notation: "compact" });

    function chartSpec(chart) {
        const values = chart.points.map(point => ({ ...point }));
        const color = { field: "label", type: "nominal", sort: values.map(p => p.label), scale: { range: colors } };
        const numericX = chart.kind === "scatter" && values.every(p => p.label.trim() && Number.isFinite(Number(p.label)));
        if (numericX) values.forEach(p => { p.x = Number(p.label); });
        const x = { field: numericX ? "x" : "label", type: numericX ? "quantitative" : "ordinal", title: chart.x_label,
            ...(numericX ? { scale: { zero: false } } : { sort: values.map(p => p.label), axis: { labelAngle: -20 } }) };
        const y = { field: "value", type: "quantitative", title: chart.y_label, scale: { zero: true } };
        const encoding = chart.kind === "pie"
            ? { theta: { field: "value", type: "quantitative" }, color: { ...color, title: chart.x_label } }
            : { x, y, tooltip: [x, y] };
        const mark = { bar: { type: "bar", cornerRadiusEnd: 3 }, line: { type: "line", point: true },
            scatter: { type: "point", filled: true, size: 100 }, pie: { type: "arc", innerRadius: 40 } }[chart.kind];
        return { $schema: "https://vega.github.io/schema/vega-lite/v5.json", data: { values }, mark, encoding,
            width: "container", height: "container", autosize: { type: "fit", contains: "padding" },
            background: "transparent", config: { view: { stroke: null }, axis: { labelColor: "#47566a", titleColor: "#2c3f57" } } };
    }

    function drawChart(chart, spec) {
        const svg = svgElement("svg", { viewBox: "0 0 730 275", role: "img", "aria-label": `${chart.y_label} by ${chart.x_label}` });
        const points = spec.data.values;
        const add = (name, attributes, text) => svg.append(svgElement(name, attributes, text));
        if (chart.kind === "pie") {
            const sum = points.reduce((total, p) => total + p.value, 0);
            let angle = -Math.PI / 2;
            const pos = (a) => `${156 + 119 * Math.cos(a)},${138 + 119 * Math.sin(a)}`;
            points.forEach((point, i) => {
                const slice = (point.value / sum) * 2 * Math.PI;
                const end = angle + Math.min(slice, 2 * Math.PI - 1e-8);
                add("path", { d: `M156,138 L${pos(angle)} A119,119 0 ${slice > Math.PI ? 1 : 0} 1 ${pos(end)} Z`,
                    fill: colors[i], stroke: "#fff", "stroke-width": 1 });
                const x = 325 + Math.floor(i / 6) * 205;
                const y = 59 + (i % 6) * 32;
                add("rect", { x, y: y - 10, width: 12, height: 12, fill: colors[i] });
                add("text", { x: x + 17, y, class: "axis-text" }, `${point.label} · ${number.format(point.value)}`);
                angle = end;
            });
            add("text", { x: 325, y: 25, class: "axis-name" }, `${chart.x_label} / ${chart.y_label}`);
            return svg;
        }

        const left = 94, right = 710, top = 15, bottom = 180;
        const min = Math.min(0, ...points.map(p => p.value));
        const max = Math.max(0, ...points.map(p => p.value)) || (min === 0 ? 1 : 0);
        const scaleY = n => bottom - (bottom - top) * (n - min) / (max - min);
        const step = (right - left) / points.length;
        const xmin = Math.min(...points.map(p => p.x ?? 0));
        const xmax = Math.max(...points.map(p => p.x ?? 0));
        const numericSpan = xmax - xmin;
        const numeric = spec.encoding.x.type === "quantitative" && Number.isFinite(numericSpan);
        const scaleX = (p, i) => numeric
            ? left + 15 + ((p.x - xmin) / (numericSpan || 1)) * (right - left - 30)
            : left + (i + 0.5) * step;
        for (let i = 0; i <= 4; i++) {
            const value = min + (i / 4) * (max - min);
            const y = scaleY(value);
            add("path", { d: `M${left},${y}H${right}`, class: "gridline" });
            add("text", { x: left - 10, y: y + 4, "text-anchor": "end", class: "axis-text" }, number.format(value));
        }
        add("path", { d: `M${left},${scaleY(0)}H${right} M${left},${top}V${bottom}`, class: "axis-line" });
        if (chart.kind === "line") {
            add("polyline", { points: points.map((p, i) => `${scaleX(p, i)},${scaleY(p.value)}`).join(" "),
                fill: "none", stroke: colors[0], "stroke-width": 3 });
        }
        points.forEach((p, i) => {
            const x = scaleX(p, i);
            const y = scaleY(p.value);
            if (chart.kind === "bar") {
                const width = Math.min(100, step * 0.63);
                add("rect", { x: x - width / 2, y: Math.min(y, scaleY(0)), width, height: Math.abs(y - scaleY(0)), fill: colors[0], rx: 2 });
            } else {
                add("circle", { cx: x, cy: y, r: 4.5, fill: colors[0] });
            }
            if (!numeric || i === 0) {
                const labelPoints = numeric
                    ? Array.from({ length: 5 }, (_, j) => ({ x: xmin + (numericSpan * j) / 4 })).filter((p, j) => numericSpan || j === 0)
                    : [p];
                for (const point of labelPoints) {
                    const labelX = scaleX(point, i);
                    add("text", { x: labelX, y: bottom + 18, transform: `rotate(-24 ${labelX} ${bottom + 18})`,
                        "text-anchor": "end", class: "axis-text" }, numeric ? number.format(point.x) : point.label);
                }
            }
        });
        add("text", { x: (left + right) / 2, y: 264, "text-anchor": "middle", class: "axis-name" }, chart.x_label);
        add("text", { transform: `translate(18 ${(bottom + top) / 2}) rotate(-90)`, "text-anchor": "middle", class: "axis-name" }, chart.y_label);
        return svg;
    }

    let vega;
    function loadVega() {
        const scripts = ["vega@5.31.0", "vega-lite@5.23.0", "vega-embed@6.29.0"];
        const load = name => new Promise((resolve, reject) => {
            const script = node("script");
            script.src = `https://cdn.jsdelivr.net/npm/${name}`;
            script.onload = resolve;
            script.onerror = reject;
            document.head.append(script);
        });
        return vega ??= scripts.reduce((prev, name) => prev.then(() => load(name)), Promise.resolve())
            .then(() => typeof window.vegaEmbed === "function").catch(() => false);
    }

    function mountChart(chart, caption) {
        const container = node("figure", null, "slide-chart");
        const drawing = node("div", null, "chart-drawing");
        const spec = chartSpec(chart);
        drawing.append(drawChart(chart, spec));
        container.append(drawing);
        // The SVG is already visible. The optional Vega-Lite renderer can enhance the live chart.
        if (document.getElementById("projector") && navigator.onLine) {
            loadVega().then(async available => {
                if (!available || !drawing.isConnected) return;
                const enhanced = node("div", null, "chart-enhanced");
                drawing.append(enhanced);
                try {
                    const result = await window.vegaEmbed(enhanced, spec, { actions: false, renderer: "svg" });
                    if (drawing.isConnected) {
                        drawing.firstElementChild.remove();
                        enhanced.classList.add("loaded");
                        new MutationObserver((_, observer) => {
                            if (drawing.isConnected) return;
                            result.finalize();
                            observer.disconnect();
                        }).observe(drawing.closest("#slide"), { childList: true });
                    } else {
                        result.finalize();
                    }
                } catch {
                    enhanced.remove();
                }
            });
        }
        if (chart.annotation || caption) {
            const note = node("figcaption", caption);
            if (chart.annotation) note.append(node("span", chart.annotation));
            container.append(note);
        }
        return container;
    }

    function render(shown, settings, topic) {
        const theme = Object.hasOwn(themes, settings.theme) ? settings.theme : "consulting";
        const slide = shown.slide;
        const body = slide.body;
        const layout = body.layout;
        const dense = (body.bullets ?? body.items)?.length >= 5;
        const article = node("article", null, `slide-card theme-${theme} stage-${shown.stage} layout-${layout}${dense ? " dense" : ""}`);
        const [office, classification] = themes[theme];
        const head = node("header", null, "slide-mast");
        head.append(node("span", office), node("span", classification), node("span", "HD / V1"));
        const content = node("div", null, "slide-content");
        const footer = node("footer", null, "slide-footer");
        article.append(head, content, footer);
        if (shown.stage === "title") {
            content.append(node("p", topic.seed.framing, "slide-kicker"), node("h1", slide.title),
                node("p", topic.subtitle, "slide-subtitle"));
            const byline = node("div", null, "slide-byline");
            if (settings.presenter_name) byline.append(node("b", settings.presenter_name));
            byline.append(node("p", topic.presenter_role));
            content.append(byline);
        } else {
            content.append(node("h1", slide.title));
            switch (body.layout) {
                case "agenda": content.append(list(body.items, true)); break;
                case "bullets": content.append(list(body.bullets)); break;
                case "big_statement": content.append(node("p", body.text, "slide-statement")); break;
                case "pull_quote": content.append(figure(`“${body.quote}”`, `— ${body.attribution}`)); break;
                case "audience_q": content.append(figure(body.question, `— ${body.asker}`)); break;
                case "chart": content.append(mountChart(body.chart, body.caption)); break;
                case "two_column": {
                    const columns = node("div", null, "slide-columns");
                    for (const side of ["left", "right"]) {
                        const column = node("section");
                        column.append(node("h2", body[`${side}_heading`]), list(body[side]));
                        columns.append(column);
                    }
                    content.append(columns);
                    break;
                }
            }
        }
        const page = shown.stage === "content" ? `${String(shown.index).padStart(2, "0")} / ${settings.length}`
            : { title: "00 / BRIEFING", audience: "Q / FLOOR", closing: "END / BRIEFING" }[shown.stage];
        footer.append(node("span", slide.footnote ?? "OFFICE OF UNSCHEDULED CONSEQUENCES"), node("span", page));
        return article;
    }

    window.Heckledeck = { render, node };
})();
