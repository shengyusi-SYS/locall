import { useEffect, useRef } from 'react';
import { Capacitor } from '@capacitor/core';
import { Button, Group, Stack, Text } from '@mantine/core';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { IconChevronRight, IconRadar } from '@tabler/icons-react';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import { api, read } from '../api/client';
import { replaceSnapshot, startForwarding } from '../api/queries';
import type { components } from '../api/schema';
import { formats } from '../i18n';
import { CopyValue, ErrorNotice, shortId } from './shared';

const windowKey = ['pairing-window'];

function DeviceId({ id, local = false }: { id: string; local?: boolean }) {
  const { t } = useTranslation();
  return <details className="pair-id inline-details row-content">
    <summary><IconChevronRight size={15} stroke={1.7} />{local && <Text component="span" size="xs" c="dimmed">{t('common.local')} · </Text>}
      <Text component="span" className="mono" size="sm">{shortId(id)}</Text>
    </summary>
    <CopyValue value={id} />
  </details>;
}

export function NearbyPairing({ id, running, disabled, connect, pending }: {
  id: string; running: boolean; disabled: boolean;
  connect: (peerId: string) => void;
  pending?: string | null;
}) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const navigate = useNavigate();
  const allowWindow = useRef(true);
  const { mutate, ...control } = useMutation({
    scope: { id: 'pairing-window' },
    mutationFn: async (open: boolean) => {
      if (open) return read(api.POST('/api/v1/pairings/window'));
      const current = client.getQueryData<components['schemas']['PairingWindow']>(windowKey);
      if (!current?.expires_at) return current;
      return read(api.DELETE('/api/v1/pairings/window', { keepalive: true }));
    },
    onSuccess: (value) => replaceSnapshot(client, windowKey, value),
  });
  const start = useMutation({ mutationFn: () => startForwarding(client) });
  useEffect(() => {
    if (!running) return;
    const show = () => { if (allowWindow.current) mutate(true); };
    const close = () => mutate(false);
    const restore = (event: PageTransitionEvent) => { if (event.persisted) show(); };
    // A mobile WebView can be backgrounded without unloading the document.
    const visibility = () => document.hidden ? close() : show();
    if (Capacitor.isNativePlatform()) {
      visibility();
      document.addEventListener('visibilitychange', visibility);
    } else {
      show();
      window.addEventListener('pagehide', close);
      window.addEventListener('pageshow', restore);
    }
    return () => {
      document.removeEventListener('visibilitychange', visibility);
      window.removeEventListener('pagehide', close);
      window.removeEventListener('pageshow', restore);
      close();
    };
  }, [running, mutate]);
  const active = running && control.isSuccess && control.variables;
  const session = useQuery({
    queryKey: windowKey,
    enabled: active,
    queryFn: ({ signal }) => read(api.GET('/api/v1/pairings/window', { signal })),
    refetchInterval: (query) => query.state.data?.expires_at ? 2000 : false,
  });
  const current = active ? session.data : undefined;
  useEffect(() => {
    if (current?.pairing_id) navigate(`/pair/${current.pairing_id}`, { replace: true });
  }, [current?.pairing_id, navigate]);
  const opened = Boolean(current?.expires_at);
  return <Stack gap="xs">
    <Group justify="space-between" gap="xs">
      <Group gap={8}><IconRadar size={19} stroke={1.6} color="var(--accent)" />
        <Text size="sm" fw={600}>{t('pair.nearby')}</Text></Group>
      <Button variant="subtle" size="compact-sm" color={opened ? 'gray' : undefined} disabled={disabled}
        loading={control.isPending || start.isPending} onClick={() => {
          if (!running) return start.mutate();
          allowWindow.current = !opened;
          mutate(!opened);
        }}>
        {opened ? t('pair.closeWindow') : running ? t('pair.openWindow') : t('node.start')}
      </Button>
    </Group>
    {current?.expires_at && <>
      <Group justify="space-between" gap={4} className="pair-window">
        <DeviceId id={id} local />
        <Text size="xs" c="dimmed">{t('pair.until', { time: formats.shortTime(current.expires_at) })}</Text>
      </Group>
      {current.nearby.map(({ peer_id }) => <Group key={peer_id} wrap="nowrap" className="nearby-row" align="flex-start" gap="xs">
        <DeviceId id={peer_id} />
        <Button variant="light" disabled={disabled} loading={pending === peer_id}
          onClick={() => connect(peer_id)}>{t('pair.connect')}</Button>
      </Group>)}
      {!current.nearby.length && <Text size="sm" c="dimmed">
        {current.lan.status === 'active' ? t('pair.openBoth') : t(`network.lan_${current.lan.status}`)}
      </Text>}
    </>}
    <ErrorNotice error={start.error ?? control.error ?? (active && session.error)} />
  </Stack>;
}
