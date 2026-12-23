import vue from '@vitejs/plugin-vue';
import { defineConfig } from 'vite';

// Fonts and icons stay files: the content security policy forbids data URLs.
export default defineConfig({ plugins: [vue()], build: { assetsInlineLimit: 0 } });
