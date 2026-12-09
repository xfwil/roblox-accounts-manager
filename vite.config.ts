import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// https://vite.dev/config/
export default defineConfig({
  plugins: [react()],
  // Cargo rewrites files under src-tauri/target during builds; watching them
  // crashes the dev server with EBUSY on Windows.
  server: { watch: { ignored: ['**/src-tauri/**'] } },
})
