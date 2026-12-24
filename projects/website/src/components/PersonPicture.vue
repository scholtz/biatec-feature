<script setup lang="ts">
defineProps<{ person: 'adam' | 'eva' | 'both' }>();
</script>

<template>
  <svg v-if="person === 'both'" viewBox="0 0 96 64" width="96" height="64" aria-hidden="true">
    <circle cx="32" cy="32" r="31" fill="#e8f2d2" stroke="#7fb51c" stroke-width="2" />
    <circle cx="64" cy="32" r="31" fill="#fbe8cb" stroke="#e79a3c" stroke-width="2" />
    <path d="M20 33l8 8 16-18" fill="none" stroke="#41600e" stroke-width="5" stroke-linecap="round" stroke-linejoin="round" />
    <path d="M66 22h14M66 32h14M66 42h9" stroke="#774400" stroke-width="4" stroke-linecap="round" />
  </svg>
  <svg v-else viewBox="0 0 64 64" width="64" height="64" aria-hidden="true">
    <defs><clipPath :id="person"><circle cx="32" cy="32" r="31" /></clipPath></defs>
    <g v-if="person === 'adam'" clip-path="url(#adam)">
      <path d="M0 0h64v64H0z" fill="#dcf5a3" />
      <path d="M8 66c1-13 10-19 24-19s23 6 24 19z" fill="#41600e" />
      <path d="M26 39h12v10c-3 4-9 4-12 0z" fill="#c98a62" />
      <path d="M20 24c0-9 5-13 12-13s12 4 12 13c0 10-5 18-12 18s-12-8-12-18z" fill="#dca07a" />
      <path d="M18 26c-2-12 5-18 15-18 9 0 15 6 13 17-2-5-4-8-7-9-6 2-13 2-17 1-2 2-3 5-4 9z" fill="#3a2414" />
      <path d="M22 34c2 9 7 11 10 11s8-2 10-11c-2 4-5 4-6 3-2-1-6-1-8 0-1 1-4 1-6-3z" fill="#3a2414" />
      <circle cx="27" cy="26" r="1.6" fill="#1a1f12" /><circle cx="37" cy="26" r="1.6" fill="#1a1f12" />
      <path d="M29 39q3 2 6 0" fill="none" stroke="#fff" stroke-width="1.6" stroke-linecap="round" />
    </g>
    <g v-else clip-path="url(#eva)">
      <path d="M0 0h64v64H0z" fill="#fbdcae" />
      <path d="M15 52c-3-16-3-42 17-42s20 26 17 42z" fill="#7a3b1c" />
      <path d="M8 66c1-12 10-18 24-18s23 6 24 18z" fill="#1a2405" />
      <path d="M26 39h12v10c-3 5-9 5-12 0z" fill="#e0a886" />
      <path d="M20 25c0-8 5-12 12-12s12 4 12 12c0 10-5 18-12 18s-12-8-12-18z" fill="#f2c3a2" />
      <path d="M19 27c0-11 6-16 14-16s13 6 12 16c-6-1-11-4-14-9-2 5-6 8-12 9z" fill="#7a3b1c" />
      <g fill="none" stroke="#1a2405" stroke-width="1.6"><circle cx="26.5" cy="28" r="4.2" /><circle cx="37.5" cy="28" r="4.2" /><path d="M30.7 28h2.6" /></g>
      <circle cx="26.5" cy="28" r="1.4" fill="#1a1f12" /><circle cx="37.5" cy="28" r="1.4" fill="#1a1f12" />
      <path d="M28 36.500q4 3.5 8 0" fill="none" stroke="#a5482f" stroke-width="1.8" stroke-linecap="round" />
    </g>
  </svg>
</template>

<style scoped>
svg { display: block; flex: none; }
</style>
