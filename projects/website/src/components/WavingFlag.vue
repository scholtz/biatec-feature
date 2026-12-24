<script setup lang="ts">
// A flag with a switch on it. It flies as long as the application gets its
// flags, and drops when no edge is left. Without JavaScript it stands still.
import { onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue';

const props = defineProps<{ flying: boolean; moving: boolean }>();

const left = 34, top = 26, width = 350, height = 212, folds = 28;
type Point = [number, number];
/** A place on the cloth, `u` from the pole and `v` from the top, at a time. */
function place(u: number, v: number, time: number, down: number): Point {
  const wave = u * 7.6 - time * 2.6 + v * 0.7;
  const swing = 15 * u ** 0.75 * (1 - 0.65 * down);
  const x = left + width * u * (1 - 0.62 * down) + 3 * u * Math.sin(wave + 1);
  return [x, top + height * v + swing * Math.sin(wave) + down * 105 * u ** 0.8];
}
const path = (points: Point[]) => `M${points.map(([x, y]) => `${x.toFixed(1)} ${y.toFixed(1)}`).join('L')}Z`;
const steps = Array.from({ length: folds + 1 }, (_, i) => i / folds);
/** An outline around the middle of the cloth, in the coordinates of the cloth at rest. */
const outline = (count: number, at: (angle: number) => Point) =>
  Array.from({ length: count }, (_, i) => at((i / count) * 2 * Math.PI)).map(([x, y]): Point => [0.5 + x / width, 0.5 + y / height]);
const pill = outline(48, (a) => [Math.cos(a) * 46 + Math.sign(Math.cos(a)) * 48, Math.sin(a) * 46]);

function draw(time: number, down: number) {
  const at = ([u, v]: Point) => place(u, v, time, down);
  const knob = outline(28, (a) => [Math.cos(a) * 34 + 48 * (1 - 2 * down), Math.sin(a) * 34]);
  return {
    cloth: path([...steps.map((u) => at([u, 0])), ...[...steps].reverse().map((u) => at([u, 1]))]),
    pill: path(pill.map(at)),
    knob: path(knob.map(at)),
    // Light on the folds, as the stops of one gradient.
    end: at([1, 0.5])[0].toFixed(1),
    shades: steps.map((u) => {
      const light = Math.cos(u * 7.6 - time * 2.6 + 0.35) * Math.min(1, u * 3);
      return {
        offset: ((at([u, 0.5])[0] - left) / (at([1, 0.5])[0] - left)).toFixed(3),
        color: light > 0 ? '#fff' : '#0b1200',
        opacity: (Math.abs(light) * (light > 0 ? 0.16 : 0.26)).toFixed(3),
      };
    }),
  };
}

const picture = shallowRef(draw(0.9, 0));
const box = ref<SVGElement>();
let time = 0.9, down = 0, last = 0, frame = 0, visible = true, still = false;
let observer: IntersectionObserver | undefined;

function next(now: number) {
  const passed = Math.min(0.05, (now - last) / 1000);
  last = now;
  time += passed;
  down += ((props.flying ? 0 : 1) - down) * Math.min(1, passed * 5);
  picture.value = draw(time, down);
  frame = requestAnimationFrame(next);
}
function update() {
  cancelAnimationFrame(frame);
  if (props.moving && visible && !still) {
    last = performance.now();
    frame = requestAnimationFrame(next);
  } else {
    down = props.flying ? 0 : 1;
    picture.value = draw(time, down);
  }
}
watch(props, update);
onMounted(() => {
  still = matchMedia('(prefers-reduced-motion: reduce)').matches;
  observer = new IntersectionObserver(([entry]) => {
    visible = entry.isIntersecting;
    update();
  });
  observer.observe(box.value!);
});
onBeforeUnmount(() => {
  cancelAnimationFrame(frame);
  observer?.disconnect();
});
</script>

<template>
  <svg ref="box" viewBox="0 0 410 380" aria-hidden="true">
    <defs>
      <linearGradient id="cloth" x1="0" y1="0" x2="1" y2="0.35"><stop offset="0" stop-color="#5d8a14" /><stop offset="0.55" stop-color="#7fb51c" /><stop offset="1" stop-color="#a6d549" /></linearGradient>
      <linearGradient id="pole" x1="0" x2="1" y1="0" y2="0"><stop offset="0" stop-color="#eef4df" /><stop offset="1" stop-color="#8b9a6d" /></linearGradient>
      <linearGradient id="folds" gradientUnits="userSpaceOnUse" :x1="left" :x2="picture.end" y1="0" y2="0"><stop v-for="(shade, i) in picture.shades" :key="i" :offset="shade.offset" :stop-color="shade.color" :stop-opacity="shade.opacity" /></linearGradient>
    </defs>
    <path :d="picture.cloth" fill="url(#cloth)" />
    <path :d="picture.pill" :class="['pill', { off: !flying }]" />
    <path :d="picture.knob" class="knob" />
    <path :d="picture.cloth" fill="url(#folds)" />
    <rect x="24" y="14" width="9" height="366" rx="3" fill="url(#pole)" />
    <circle cx="28.5" cy="11" r="9" fill="#dcf5a3" />
  </svg>
</template>

<style scoped>
svg { display: block; width: 100%; height: auto; overflow: visible; }
.pill { fill: #1a2405; transition: fill 0.4s; }
.pill.off { fill: #7a4a10; }
.knob { fill: #dcf5a3; }
</style>
