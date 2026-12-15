import { defineConfig } from 'wxt';
import path from 'path';

// See https://wxt.dev/api/config.html
export default defineConfig({
  modules: ['@wxt-dev/module-react'],
  alias: {
    '@': path.resolve(__dirname, './'),
  },
  manifest: {
    name: 'SecureFox',
    description: 'Local-first password manager with Git synchronization',
    // Version is intentionally omitted: WXT falls back to package.json, which the
    // release script bumps together with Cargo.toml (FR-18). A hardcoded value here
    // silently drifted away from the CLI version.
    permissions: [
      'storage',
      'tabs',
      'activeTab',
      'clipboardWrite',
      'contextMenus',
      'notifications',
      'alarms'
    ],
    host_permissions: [
      'http://localhost:8787/*',  // Local API server
      'http://127.0.0.1:8787/*'
    ],
    action: {
      default_popup: 'popup.html',
      default_icon: {
        '16': 'icon/16.png',
        '32': 'icon/32.png',
        '48': 'icon/48.png',
        '128': 'icon/128.png'
      }
    },
    icons: {
      '16': 'icon/16.png',
      '32': 'icon/32.png',
      '48': 'icon/48.png',
      '128': 'icon/128.png'
    }
  }
});
