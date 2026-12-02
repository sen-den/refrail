/**
 * A small force simulation for the code map, after d3-force's model: a velocity Verlet step with
 * many-body repulsion, collision by radius, spring links, a pull toward the center and the middle
 * kept at the origin. Pairs are
 * compared directly (the map shows a few hundred nodes at most), and the simulation cools from
 * `alpha` 1 to rest in about 300 steps.
 */

export type SimNode = {
  key: string;
  r: number;
  x: number;
  y: number;
  vx: number;
  vy: number;
  /** Held in place while dragged. */
  fx: number | null;
  fy: number | null;
  /** Repels others in proportion; a hub repels little. */
  charge: number;
};

export type SimLink = {
  source: SimNode;
  target: SimNode;
  /** Rest length beyond the two radii. */
  gap: number;
  strength: number;
};

const VELOCITY_DECAY = 0.4;
const ALPHA_MIN = 0.002;
const ALPHA_DECAY = 1 - Math.pow(0.001, 1 / 300);
const CENTER = 0.02;
const COLLIDE = 0.8;
const PAD = 3;
/** Beyond this distance (world units) repulsion stops. */
const FAR = 900;

export class Simulation {
  nodes: SimNode[] = [];
  links: SimLink[] = [];
  alpha = 1;
  alphaTarget = 0;

  get resting(): boolean {
    return this.alpha < ALPHA_MIN && this.alphaTarget === 0;
  }

  /** Warms the simulation so it moves again, to at least `alpha`. */
  heat(alpha: number) {
    this.alpha = Math.max(this.alpha, alpha);
  }

  tick() {
    this.alpha += (this.alphaTarget - this.alpha) * ALPHA_DECAY;
    const alpha = this.alpha;
    const nodes = this.nodes;
    const n = nodes.length;

    // Links: a spring toward each link's rest length, the lighter end moving more.
    const degree = new Map<SimNode, number>();
    for (const l of this.links) {
      degree.set(l.source, (degree.get(l.source) ?? 0) + 1);
      degree.set(l.target, (degree.get(l.target) ?? 0) + 1);
    }
    for (const l of this.links) {
      const s = l.source;
      const t = l.target;
      let x = t.x + t.vx - s.x - s.vx || jiggle();
      let y = t.y + t.vy - s.y - s.vy || jiggle();
      const d = Math.sqrt(x * x + y * y);
      const rest = s.r + t.r + l.gap;
      const k = ((d - rest) / d) * alpha * l.strength;
      x *= k;
      y *= k;
      const ds = degree.get(s) ?? 1;
      const dt = degree.get(t) ?? 1;
      const bias = ds / (ds + dt);
      t.vx -= x * bias;
      t.vy -= y * bias;
      s.vx += x * (1 - bias);
      s.vy += y * (1 - bias);
    }

    // Repulsion and collision, pair by pair.
    for (let i = 0; i < n; i++) {
      const a = nodes[i];
      for (let j = i + 1; j < n; j++) {
        const b = nodes[j];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        if (dx === 0 && dy === 0) {
          dx = jiggle();
          dy = jiggle();
        }
        let d2 = dx * dx + dy * dy;
        const reach = a.r + b.r + PAD;
        if (d2 < reach * reach) {
          // Overlapping: push apart, the bigger one moving less.
          const d = Math.sqrt(d2);
          const push = ((reach - d) / d) * COLLIDE;
          const wa = (b.r * b.r) / (a.r * a.r + b.r * b.r);
          a.vx -= dx * push * wa;
          a.vy -= dy * push * wa;
          b.vx += dx * push * (1 - wa);
          b.vy += dy * push * (1 - wa);
        }
        if (d2 > FAR * FAR) continue;
        d2 = Math.max(d2, 25);
        // Each repels the other by its own charge.
        const fa = (b.charge * alpha) / d2;
        const fb = (a.charge * alpha) / d2;
        a.vx -= dx * fa;
        a.vy -= dy * fa;
        b.vx += dx * fb;
        b.vy += dy * fb;
      }
    }

    for (const p of nodes) {
      p.vx -= p.x * CENTER * alpha;
      p.vy -= p.y * CENTER * alpha;
      if (p.fx !== null && p.fy !== null) {
        p.x = p.fx;
        p.y = p.fy;
        p.vx = 0;
        p.vy = 0;
        continue;
      }
      p.vx *= 1 - VELOCITY_DECAY;
      p.vy *= 1 - VELOCITY_DECAY;
      p.x += p.vx;
      p.y += p.vy;
    }

    // The free nodes keep their middle at the origin, so the view stays on them when nodes come
    // and go (a node being dragged is left where it is held).
    let sx = 0;
    let sy = 0;
    let free = 0;
    for (const p of nodes) {
      if (p.fx !== null) continue;
      sx += p.x;
      sy += p.y;
      free++;
    }
    if (free > 0) {
      sx /= free;
      sy /= free;
      for (const p of nodes) {
        if (p.fx !== null) continue;
        p.x -= sx;
        p.y -= sy;
      }
    }
  }
}

function jiggle(): number {
  return (Math.random() - 0.5) * 1e-6;
}
