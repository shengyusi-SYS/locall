import { useTranslation } from 'react-i18next';
import { Button, Container, Paper, PasswordInput, Stack, Text, Title } from '@mantine/core';
import { useState } from 'react';
import { useLocalizedForm } from '../useLocalizedForm';
import { useSessionChange } from '../session';
import { api, read } from '../api/client';
import { LanguageMenu } from '../components/LanguageMenu';
import { ErrorNotice } from '../components/shared';

export function AuthPage() {
  const { t } = useTranslation();
  const loopback = ['localhost', '127.0.0.1', '[::1]'].includes(window.location.hostname);
  const [passwordLogin, setPasswordLogin] = useState(!loopback);
  const form = useLocalizedForm({ initialValues: { password: '' }, validate: { password: (value) => value ? null : t('auth.enter') } });
  const mutation = useSessionChange(() => read(api.POST('/api/v1/session', { body: form.values })));
  return <div className="auth-page"><Container className="auth-container" size={440} w="100%" p={0}>
    <div className="auth-brand"><img className="brand-mark" src="/locall.svg" alt="" /><Text fw={600} size="xl">Locall</Text><LanguageMenu /></div>
    <Paper className="auth-panel">{!passwordLogin ? <Stack gap="lg"><div><Title order={1} mb={8}>{t('auth.local')}</Title><Text size="sm" c="dimmed">{t('auth.openHint')}</Text></div>
      <Button component="a" href="locall://open">{t('auth.open')}</Button>
      <Button variant="subtle" onClick={() => setPasswordLogin(true)}>{t('auth.passwordLogin')}</Button>
    </Stack> : <><Title order={1} mb={8}>{t('auth.remote')}</Title><Text size="sm" c="dimmed" mb="lg" className="mono">{window.location.host}</Text>
      <form onSubmit={form.onSubmit(() => { if (!mutation.isPending) mutation.mutate(); })}><Stack gap="md">
        <PasswordInput label={t('auth.password')} autoComplete="current-password" disabled={mutation.isPending} {...form.getInputProps('password')} />
        <ErrorNotice error={mutation.error} /><Button type="submit" fullWidth loading={mutation.isPending}>{t('auth.signIn')}</Button>
      </Stack></form>
    </>}</Paper>
  </Container></div>;
}
