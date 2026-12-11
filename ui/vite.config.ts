import { resolve } from 'node:path'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

const root = resolve(__dirname)

export default defineConfig({
  root,
  plugins: [react()],
  clearScreen: false,
  server: {
    port: 1420,
    strictPort: true,
    host: '127.0.0.1',
    // design/ (tokens, components, fonts) lives outside ui/
    fs: { allow: [resolve(root, '..')] },
  },
  build: {
    outDir: resolve(root, 'dist'),
    emptyOutDir: true,
    target: 'safari15',
    rollupOptions: {
      input: { main: resolve(root, 'index.html'), toast: resolve(root, 'toast.html') },
    },
  },
})
