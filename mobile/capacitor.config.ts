import type { CapacitorConfig } from '@capacitor/cli';
import { dependencies } from './package.json';

const config: CapacitorConfig = {
  appId: 'fun.eztools.locall',
  appName: 'Locall',
  webDir: '../web/dist',
  android: { allowMixedContent: false },
  ios: {
    // NodeHost responses contain a local login token and unclaimed invitations.
    loggingBehavior: 'none',
    includePlugins: Object.keys(dependencies).filter(name => name !== '@capgo/capacitor-share-target'),
  },
  plugins: {
    // Capacitor handles older WebViews with native padding; newer WebViews
    // expose edge-to-edge safe areas to the page without adding that padding.
    SystemBars: { insetsHandling: 'css', initialViewportFitValueHint: 'cover', style: 'DEFAULT' },
    CapacitorCookies: { enabled: true },
    // Requests use the explicit CapacitorHttp adapter, not global fetch patching.
    CapacitorHttp: { enabled: false },
  },
};

export default config;
