import './i18n';
import { useTranslation } from 'react-i18next';
import React from 'react';
import ReactDOM from 'react-dom/client';
import { MantineProvider } from '@mantine/core';
import { Notifications } from '@mantine/notifications';
import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { BrowserRouter } from 'react-router-dom';
import { Capacitor } from '@capacitor/core';
import { Button, Center, Loader, Stack, Text } from '@mantine/core';
import '@mantine/core/styles.css';
import '@mantine/notifications/styles.css';
import './styles.css';
import { App } from './App';
import { LanguageMenu } from './components/LanguageMenu';
import { theme } from './theme';
import { captureLaunchContext } from './session';

const client = new QueryClient({ defaultOptions: {
  // The management API can be local even while the browser reports offline.
  queries: { staleTime: 2000, retry: 1, networkMode: 'always', refetchOnReconnect: true },
  mutations: { networkMode: 'always', retry: false },
} });

const root = ReactDOM.createRoot(document.getElementById('root')!);
function renderApp() {
  const launch = captureLaunchContext();
  root.render(
  <React.StrictMode><QueryClientProvider client={client}><MantineProvider theme={theme} defaultColorScheme="auto">
    <Notifications position="top-right" limit={2} />
    <BrowserRouter><App launch={launch} /></BrowserRouter>
  </MantineProvider></QueryClientProvider></React.StrictMode>,
); }

function StartupError() {
  const { t } = useTranslation();
  return <Center mih="100dvh" p="md"><Stack align="center">
    <LanguageMenu />
    <Text fw={600}>{t('startup.failed')}</Text>
    <Text size="sm" c="dimmed">{t('startup.check')}</Text>
    <Button onClick={() => window.location.reload()}>{t('common.retry')}</Button>
  </Stack></Center>;
}

if (Capacitor.isNativePlatform()) {
  root.render(<MantineProvider theme={theme} defaultColorScheme="auto"><Center mih="100dvh"><Loader size="sm" /></Center></MantineProvider>);
  void import('./native').then((module) => module.initializeNativeCapabilities()).then(renderApp).catch(() => {
    root.render(<MantineProvider theme={theme} defaultColorScheme="auto"><StartupError /></MantineProvider>);
  });
} else renderApp();
