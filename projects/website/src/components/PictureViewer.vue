<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue';
import { ChevronLeft, ChevronRight, Maximize2, Minimize2, X } from '@lucide/vue';
import { useSite } from '../i18n';

/**
 * A picture with `data-lightbox` on its link opens here, large, over the page.
 * Without JavaScript the link still leads to the picture itself.
 */
const { t } = useSite();
const box = ref<HTMLDialogElement>();
const stage = ref<HTMLElement>();
const pictures = ref<{ src: string; alt: string }[]>([]);
let anchors: HTMLAnchorElement[] = [];
const index = ref(0);
const full = ref(false);
let opener: HTMLElement | undefined;

const picture = computed(() => pictures.value[index.value]);
const many = computed(() => pictures.value.length > 1);

async function open(anchor: HTMLAnchorElement) {
  anchors = [...document.querySelectorAll<HTMLAnchorElement>('a[data-lightbox]')];
  pictures.value = anchors.map((a) => ({ src: a.href, alt: a.querySelector('img')?.alt ?? '' }));
  index.value = Math.max(0, anchors.indexOf(anchor));
  full.value = false;
  opener = anchor;
  // The content has to exist before the dialog opens, or the focus does not find the close button.
  await nextTick();
  box.value?.showModal();
}

// The large pictures next to the one in view are fetched before they are asked for.
watch([pictures, index], () => {
  const count = pictures.value.length;
  for (const step of [0, 1, -1]) {
    const next = pictures.value[(index.value + step + count) % count];
    if (next) new Image().src = next.src;
  }
});

function onClick(event: MouseEvent) {
  // Let the browser do its own thing for "open in a new tab" and the like.
  if (event.defaultPrevented || event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
  const anchor = (event.target as Element | null)?.closest<HTMLAnchorElement>('a[data-lightbox]');
  if (!anchor || typeof box.value?.showModal !== 'function') return;
  event.preventDefault();
  open(anchor);
}

function go(step: number) {
  const count = pictures.value.length;
  if (count < 2) return;
  index.value = (index.value + step + count) % count;
  opener = anchors[index.value];
  full.value = false;
  nextTick(() => stage.value?.scrollTo(0, 0));
}

const close = () => box.value?.close();
// The browser returns the focus by itself, but not in every one.
const closed = () => {
  opener?.focus({ preventScroll: true });
  opener?.scrollIntoView({ block: 'nearest' });
};

function onKey(event: KeyboardEvent) {
  if (event.altKey || event.ctrlKey || event.metaKey) return;
  // In full size the arrows are for moving around the picture.
  if (!many.value || full.value) return;
  const rtl = box.value ? getComputedStyle(box.value).direction === 'rtl' : false;
  if (event.key === 'ArrowRight') go(rtl ? -1 : 1);
  else if (event.key === 'ArrowLeft') go(rtl ? 1 : -1);
  else if (event.key === 'Home') go(-index.value);
  else if (event.key === 'End') go(pictures.value.length - 1 - index.value);
  else return;
  event.preventDefault();
}

// A click beside the picture closes it. In full size the empty part is the scroll bar.
// Both the press and the release have to be there, or a drag that ends outside the picture would close it.
let pressed: EventTarget | null = null;
function onBackdrop(event: MouseEvent) {
  const started = pressed;
  pressed = null;
  if (started !== event.target) return;
  if (event.target === box.value || (event.target === stage.value && !full.value)) close();
}

// Full size starts where the visitor clicked.
async function zoom(event?: MouseEvent) {
  const img = event?.target as HTMLImageElement | undefined;
  const point = img && event ? { x: event.offsetX / img.clientWidth, y: event.offsetY / img.clientHeight } : { x: 0.5, y: 0.5 };
  full.value = !full.value;
  await nextTick();
  const area = stage.value;
  const now = area?.querySelector('img');
  if (!area || !now || !full.value) return;
  area.focus({ preventScroll: true });
  area.scrollTo(now.offsetLeft + point.x * now.clientWidth - area.clientWidth / 2, now.offsetTop + point.y * now.clientHeight - area.clientHeight / 2);
}

// The pages are static, so the links present now are all there will be.
// Only now is the link known to open a dialog; before, and without scripts, it leads to the picture.
onMounted(() => {
  if (typeof box.value?.showModal !== 'function') return;
  document.addEventListener('click', onClick);
  document.documentElement.classList.add('viewer-ready');
  for (const a of document.querySelectorAll('a[data-lightbox]')) a.setAttribute('aria-haspopup', 'dialog');
});
onBeforeUnmount(() => {
  document.removeEventListener('click', onClick);
  document.documentElement.classList.remove('viewer-ready');
});
</script>

<template>
  <dialog ref="box" class="viewer" :aria-label="picture?.alt || undefined" @pointerdown="pressed = $event.target" @click="onBackdrop" @keydown="onKey" @close="closed">
    <template v-if="picture">
      <div ref="stage" class="stage" :class="{ full }" :tabindex="full ? 0 : undefined" :aria-label="full ? picture.alt : undefined" :role="full ? 'group' : undefined">
        <img :key="picture.src" :src="picture.src" alt="" :class="full ? 'out' : 'in'" @click="zoom" />
      </div>
      <p class="caption" aria-live="polite"><span v-if="many" class="count">{{ index + 1 }} / {{ pictures.length }}</span>{{ picture.alt }}</p>
      <div class="tools">
        <button type="button" :title="full ? t('lightbox.fit') : t('lightbox.full')" :aria-label="full ? t('lightbox.fit') : t('lightbox.full')" @click="zoom()">
          <Minimize2 v-if="full" :size="22" aria-hidden="true" /><Maximize2 v-else :size="22" aria-hidden="true" />
        </button>
        <button type="button" class="close" :title="t('lightbox.close')" :aria-label="t('lightbox.close')" autofocus @click="close"><X :size="24" aria-hidden="true" /></button>
      </div>
      <template v-if="many">
        <button type="button" class="step before" :title="t('lightbox.previous')" :aria-label="t('lightbox.previous')" @click="go(-1)"><ChevronLeft :size="30" aria-hidden="true" /></button>
        <button type="button" class="step after" :title="t('lightbox.next')" :aria-label="t('lightbox.next')" @click="go(1)"><ChevronRight :size="30" aria-hidden="true" /></button>
      </template>
    </template>
  </dialog>
</template>

<style>
html.viewer-ready a[data-lightbox] { cursor: zoom-in; }
html:has(dialog.viewer[open]) { overflow: hidden; }
</style>

<style scoped>
.viewer { width: 100%; height: 100dvh; max-width: none; max-height: none; margin: 0; padding: 0; border: 0; background: var(--deep); color: #fff; overflow: hidden; }
.viewer[open] { display: grid; grid-template-rows: minmax(0, 1fr) auto; }
.viewer::backdrop { background: none; }
.stage { grid-row: 1; display: flex; overflow: auto; padding: 64px 72px 8px; overscroll-behavior: contain; }
.stage img { margin: auto; display: block; border-radius: 6px; background: #fff; box-shadow: 0 20px 60px -20px #000; }
.stage img.in { max-width: 100%; max-height: 100%; object-fit: contain; cursor: zoom-in; }
.stage img.out { max-width: none; cursor: zoom-out; }
.caption { grid-row: 2; justify-self: center; margin: 0; padding: 10px 72px 18px; text-align: center; color: var(--tint); font-size: 0.95rem; }
.count { color: var(--tint); font-variant-numeric: tabular-nums; margin-inline-end: 12px; }
button { display: grid; place-items: center; width: 46px; height: 46px; padding: 0; border: 0; border-radius: 50%; background: #ffffff1f; color: #fff; cursor: pointer; transition: background 0.15s; }
button:hover { background: #ffffff3d; }
button:focus-visible { outline-color: var(--tint); }
.tools { position: absolute; inset-block-start: 12px; inset-inline-end: 12px; display: flex; gap: 10px; }
.step { position: absolute; inset-block-start: 50%; translate: 0 -50%; }
.before { inset-inline-start: 12px; }
.after { inset-inline-end: 12px; }
.viewer:dir(rtl) .step svg { scale: -1 1; }
@media (max-width: 640px) {
  .stage { padding: 62px 8px 8px; }
  .caption { padding: 12px 66px 18px; min-height: 76px; }
  .step { inset-block-start: auto; inset-block-end: 14px; translate: none; }
}
@media (prefers-reduced-motion: no-preference) {
  .viewer[open] { animation: show 0.16s ease-out; }
}
@keyframes show { from { opacity: 0; } }
@media (forced-colors: active) { button { border: 1px solid ButtonText; } }
</style>
