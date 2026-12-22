// The panel's core (apps/skynet-cli/src/panel/core.rs), drawn on a canvas.
{
  const TAU = Math.PI * 2, POINTS = 640, TICKS = 96;
  // spin, swell, tempo, heat, then the colour
  const STATES = {
    listen: { m: [0.035, 0.13, 3.2, 0.65], c: [98, 214, 255], title: "Dinliyorum", line: "“Skynet, not alanına Ayşe yaz.”" },
    think: { m: [0.11, 0.09, 1.7, 0.7], c: [255, 226, 190], title: "Düşünüyorum", line: "Penceredeki öğelere bakıyor" },
    work: { m: [0.17, 0.06, 2.4, 0.95], c: [255, 92, 51], title: "Çalışıyorum", line: "Not alanına “Ayşe” yazıyor" },
    wait: { m: [0, 0.03, 1, 0.75], c: [255, 176, 32], title: "Onayını bekliyorum", line: "Riskli adımda durur ve sana sorar" },
    done: { m: [0.03, 0.02, 0.6, 0.8], c: [110, 231, 176], title: "Tamam", line: "“Not alanına Ayşe yazdım.”" },
  };
  const ORDER = Object.keys(STATES);

  const points = Array.from({ length: POINTS }, (_, i) => {
    const y = 1 - 2 * (i + 0.5) / POINTS, ring = Math.sqrt(1 - y * y);
    const a = TAU * (1 - 2 / (1 + Math.sqrt(5))) * i;
    return [ring * Math.cos(a), y, ring * Math.sin(a)];
  });
  const pairs = new Set();
  points.forEach((a, i) => {
    points.map((b, j) => [(a[0] - b[0]) ** 2 + (a[1] - b[1]) ** 2 + (a[2] - b[2]) ** 2, j])
      .filter(([, j]) => j !== i).sort((p, q) => p[0] - q[0]).slice(0, 3)
      .forEach(([, j]) => pairs.add(Math.min(i, j) * POINTS + Math.max(i, j)));
  });
  const links = [...pairs].map((k) => [Math.floor(k / POINTS), k % POINTS]);

  const canvas = document.getElementById("core"), ctx = canvas.getContext("2d");
  const title = document.getElementById("core-title"), line = document.getElementById("core-line");
  const buttons = [...document.querySelectorAll("[data-state]")];
  const still = matchMedia("(prefers-reduced-motion: reduce)");
  let state = "listen", now = [...STATES.listen.m], tint = [...STATES.listen.c];
  let turn = 0.1, wave = 0, last = 0, since = 0, auto = true, visible = true, frame = 0;

  const show = (name) => {
    state = name;
    since = 0;
    title.textContent = STATES[name].title;
    title.style.color = `rgb(${STATES[name].c})`;
    line.textContent = STATES[name].line;
    buttons.forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.state === name)));
  };

  const light = (a, c = tint) => `rgba(${c.map(Math.round)},${Math.max(0, Math.min(1, a))})`;

  const halo = (x, y, r, a, c) => {
    const g = ctx.createRadialGradient(x, y, 0, x, y, r);
    [[0, 1], [0.35, 0.55], [0.7, 0.14], [1, 0]].forEach(([at, s]) => g.addColorStop(at, light(a * s, c)));
    ctx.fillStyle = g;
    ctx.beginPath();
    ctx.arc(x, y, r, 0, TAU);
    ctx.fill();
  };

  const draw = () => {
    const size = canvas.clientWidth, scale = Math.min(devicePixelRatio || 1, 2);
    if (!size) return;
    if (canvas.width !== Math.round(size * scale)) canvas.width = canvas.height = Math.round(size * scale);
    ctx.setTransform(scale, 0, 0, scale, 0, 0);
    ctx.clearRect(0, 0, size, size);
    const mid = size / 2, radius = size * 0.335;
    const heat = now[3] * (0.82 + 0.18 * (0.5 + 0.5 * Math.sin(wave * 0.9)));
    halo(mid, mid, mid, 0.13 * heat);
    halo(mid, mid, radius * 0.62, 0.62 * heat);
    halo(mid, mid, radius * 0.2, 0.6 * heat, [255, 255, 255]);

    const sin = Math.sin(turn * TAU), cos = Math.cos(turn * TAU), ts = Math.sin(0.38), tc = Math.cos(0.38);
    const seen = points.map(([x, y, z]) => {
      const swell = Math.sin(3.1 * x + wave) * Math.sin(2.7 * y - wave * 0.8) + 0.6 * Math.sin(5.3 * z + 1.9 * y + wave * 1.3);
      const x1 = x * cos + z * sin, z1 = z * cos - x * sin;
      const y2 = y * tc - z1 * ts, z2 = y * ts + z1 * tc;
      const s = radius * (1 + now[1] * swell) * (1 + 0.14 * z2);
      return [mid + x1 * s, mid + y2 * s, (z2 + 1) / 2];
    });
    // Lines and points share a few brightness steps, so each step is one path.
    const STEPS = 8, group = (items, depth) => {
      const out = Array.from({ length: STEPS }, () => []);
      items.forEach((it) => out[Math.max(0, Math.min(STEPS - 1, Math.floor(depth(it) * STEPS)))].push(it));
      return out;
    };
    ctx.lineWidth = 1;
    group(links, ([a, b]) => (seen[a][2] + seen[b][2]) / 2).forEach((set, i) => {
      const front = (i + 0.5) / STEPS;
      ctx.strokeStyle = light(0.03 + 0.2 * front * front);
      ctx.beginPath();
      set.forEach(([a, b]) => { ctx.moveTo(seen[a][0], seen[a][1]); ctx.lineTo(seen[b][0], seen[b][1]); });
      ctx.stroke();
    });
    const grain = Math.max(0.6, Math.min(1.5, radius / 150));
    group(seen, (p) => p[2]).forEach((set, i) => {
      const front = (i + 0.5) / STEPS, r = grain * (0.55 + 1.05 * front);
      ctx.fillStyle = light(0.12 + 0.88 * front * front);
      ctx.beginPath();
      set.forEach(([x, y]) => { ctx.moveTo(x + r, y); ctx.arc(x, y, r, 0, TAU); });
      ctx.fill();
    });
    const dial = radius * 1.36, head = (turn * 2) % 1, busy = Math.min(1, now[0] / 0.17);
    ctx.lineWidth = 1.2;
    for (let i = 0; i < TICKS; i++) {
      const at = i / TICKS, lit = busy * Math.max(0, 1 - ((head - at + 1) % 1) / 0.3);
      const end = dial * (1 + (i % 8 ? 0.028 : 0.055)), c = Math.cos(at * TAU - TAU / 4), s = Math.sin(at * TAU - TAU / 4);
      ctx.strokeStyle = light(0.2 + 0.8 * lit);
      ctx.beginPath();
      ctx.moveTo(mid + c * dial, mid + s * dial);
      ctx.lineTo(mid + c * end, mid + s * end);
      ctx.stroke();
    }
  };

  const tick = (t) => {
    const dt = Math.min(0.1, (t - last) / 1000), k = 1 - Math.exp(-dt * 4.5);
    last = t;
    since += dt;
    if (auto && since > 4) show(ORDER[(ORDER.indexOf(state) + 1) % ORDER.length]);
    now = now.map((v, i) => v + (STATES[state].m[i] - v) * k);
    tint = tint.map((v, i) => v + (STATES[state].c[i] - v) * k);
    turn = (turn + now[0] * dt) % 1;
    wave += now[2] * dt;
    draw();
    frame = requestAnimationFrame(tick);
  };
  const settle = () => { now = [...STATES[state].m]; tint = [...STATES[state].c]; draw(); };
  const run = () => {
    cancelAnimationFrame(frame);
    frame = 0;
    if (still.matches) return settle();
    if (visible && !document.hidden) { last = performance.now(); frame = requestAnimationFrame(tick); }
  };

  buttons.forEach((b) => b.addEventListener("click", () => {
    auto = false;
    show(b.dataset.state);
    if (still.matches) settle();
  }));
  const watch = new IntersectionObserver(([e]) => { visible = e.isIntersecting; run(); });
  watch.observe(canvas);
  document.addEventListener("visibilitychange", run);
  still.addEventListener("change", run);
  addEventListener("resize", () => { if (!frame) draw(); });
  show(state);
  settle();
}
