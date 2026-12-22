// Runs the theme's shader over its still image. The still is always there underneath: it is
// the first paint, and what stays when WebGL is missing, the context is lost, the machine is
// too slow, or the reader asked for no motion.
//
// The canvas lies in a frame with the still's aspect ratio that covers the host, the way
// `object-fit: cover` crops the still. So the shader draws the same composition as the still
// and starts on the same picture. Only the visible part of the frame is drawn (scissor).
import { art, shader } from './shader';

const FRAME_MS = 1000 / 30;
/** Internal resolution, in device pixels per CSS pixel. A slow machine moves right. */
const SCALES = [1.5, 1.1, 0.8];
/** A drawn frame slower than this, on average, is not keeping up. */
const SLOW_MS = 52;
const AWAY = -9000;

export interface Metal {
  setPaused(paused: boolean): void;
}

/** Returns null when the art has to stay still. */
export function mountMetal(host: HTMLElement, frame: HTMLElement): Metal | null {
  const canvas = document.createElement('canvas');
  const gl = canvas.getContext('webgl', {
    alpha: false,
    antialias: false,
    depth: false,
    powerPreference: 'low-power',
    failIfMajorPerformanceCaveat: true,
  });
  if (!gl) return null;

  const program = gl.createProgram();
  for (const [type, source] of [
    [gl.VERTEX_SHADER, 'attribute vec2 a; void main() { gl_Position = vec4(a, 0, 1); }'],
    [gl.FRAGMENT_SHADER, shader],
  ] as const) {
    const s = gl.createShader(type)!;
    gl.shaderSource(s, source);
    gl.compileShader(s);
    gl.attachShader(program, s);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) return null;
  gl.useProgram(program);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  const attribute = gl.getAttribLocation(program, 'a');
  gl.enableVertexAttribArray(attribute);
  gl.vertexAttribPointer(attribute, 2, gl.FLOAT, false, 0, 0);
  const at = (name: string) => gl.getUniformLocation(program, name);
  const [uSize, uPointer, uTime] = [at('r'), at('m'), at('t')];
  gl.enable(gl.SCISSOR_TEST);

  let step = 0;
  let scale = 1;
  let time = art.startTime;
  let raf = 0;
  let last = 0;
  let slow = 0;
  let paused = false;
  let visible = false;
  let dead = false;
  // The pointer in CSS pixels of the frame, eased toward its target. Entering and leaving
  // goes through a point outside the art, so the metal never snaps.
  let pointer: [number, number] | null = null;
  let target: [number, number] | null = null;
  let leaving = false;

  const resize = () => {
    scale = Math.min(devicePixelRatio || 1, SCALES[step]);
    const f = frame.getBoundingClientRect();
    const h = host.getBoundingClientRect();
    canvas.width = Math.round(f.width * scale);
    canvas.height = Math.round(f.height * scale);
    gl.viewport(0, 0, canvas.width, canvas.height);
    gl.scissor(
      Math.floor((h.left - f.left) * scale),
      Math.floor((f.bottom - h.bottom) * scale),
      Math.ceil(h.width * scale) + 1,
      Math.ceil(h.height * scale) + 1,
    );
  };

  const draw = () => {
    if (pointer && target) {
      pointer[0] += (target[0] - pointer[0]) * 0.12;
      pointer[1] += (target[1] - pointer[1]) * 0.12;
      if (leaving && Math.hypot(target[0] - pointer[0], target[1] - pointer[1]) < 40) pointer = target = null;
    }
    gl.uniform2f(uSize, canvas.width, canvas.height);
    gl.uniform2f(
      uPointer,
      pointer ? pointer[0] * scale : AWAY,
      pointer ? canvas.height - pointer[1] * scale : AWAY,
    );
    gl.uniform1f(uTime, time);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  };

  const stop = () => {
    cancelAnimationFrame(raf);
    raf = 0;
  };
  const giveUp = () => {
    dead = true;
    stop();
    canvas.remove();
    sizes.disconnect();
    seen.disconnect();
  };

  const tick = (now: number) => {
    raf = requestAnimationFrame(tick);
    const elapsed = now - last;
    if (elapsed < FRAME_MS - 4) return;
    last = now;
    // A gap this long is a paused tab or a debugger, not a slow frame.
    if (elapsed < 400) {
      time += (elapsed / 1000) * art.timeScale;
      slow = slow * 0.93 + elapsed * 0.07;
      if (slow > SLOW_MS) {
        slow = 0;
        if (++step === SCALES.length) return giveUp();
        resize();
      }
    }
    draw();
  };
  const sync = () => {
    const run = visible && !paused && !dead && !document.hidden;
    if (run && !raf) {
      last = performance.now();
      slow = 0;
      raf = requestAnimationFrame(tick);
    } else if (!run) stop();
  };

  const sizes = new ResizeObserver(() => {
    resize();
    draw();
  });
  const seen = new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    sync();
  });

  const outside = (x: number, y: number): [number, number] => {
    const f = frame.getBoundingClientRect();
    const h = host.getBoundingClientRect();
    const dx = x - (h.left - f.left + h.width / 2);
    const dy = y - (h.top - f.top + h.height / 2);
    const far = (f.height * 0.9) / Math.max(1, Math.hypot(dx, dy));
    return [x + dx * far, y + dy * far];
  };
  host.parentElement!.addEventListener('pointermove', (e) => {
    if (e.pointerType === 'touch') return;
    const f = frame.getBoundingClientRect();
    const here: [number, number] = [e.clientX - f.left, e.clientY - f.top];
    pointer ??= outside(...here);
    target = here;
    leaving = false;
  });
  host.parentElement!.addEventListener('pointerleave', () => {
    if (!pointer) return;
    target = outside(...pointer);
    leaving = true;
  });
  document.addEventListener('visibilitychange', sync);
  canvas.addEventListener('webglcontextlost', giveUp);

  resize();
  draw();
  frame.append(canvas);
  sizes.observe(host);
  seen.observe(host);
  requestAnimationFrame(() => canvas.classList.add('live'));

  return {
    setPaused(value) {
      paused = value;
      sync();
    },
  };
}
