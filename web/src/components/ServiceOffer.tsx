import { useContext } from 'react';
import { Button, Group, Paper, Stack, Text } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useTranslation } from 'react-i18next';
import { useNavigate } from 'react-router-dom';
import type { components } from '../api/schema';
import { capabilities } from '../capabilities';
import { formats } from '../i18n';
import { receivedKey } from '../serviceCatalog';
import { entryAddress, formatEndpoint } from '../servicePresentation';
import { LocalManagement } from '../session';
import { ErrorNotice, PageHeader, ServiceIcon } from './shared';
import { useJoinService } from './useJoinService';

export function ServiceOffer({ offer, invitation, onAccepted, onCancel }: {
  offer: components['schemas']['ShareOffer']; invitation: string; onAccepted: (value: string) => void; onCancel: () => void;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const local = useContext(LocalManagement);
  const { service, provider_name: provider } = offer;
  const { id, peer_id, name, endpoints, adapter, expires_at: expires } = service;
  const single = !adapter && endpoints.length === 1 ? endpoints[0] : undefined;
  const open = local && single?.web_url && single.state === 'ready';
  const copy = !open && single?.state === 'ready' && navigator.clipboard;
  const { join, error, dialogs } = useJoinService((_, entries) => {
    onAccepted(invitation);
    const entry = entries.length === 1 && entries[0].access === 'ready' ? entries[0] : undefined;
    if (open && entry?.web_url) {
      void capabilities.openUrl(entry.web_url).catch(() => notifications.show({ color: 'red', message: t('service.openFailed') }));
    } else if (copy && entry) {
      void copy.writeText(entryAddress(entry)).then(() => notifications.show({ message: t('common.copied') })).catch(() => undefined);
    }
    navigate('/?' + new URLSearchParams({ received: receivedKey(peer_id, id) }), { replace: true });
  });
  return <div className="page-narrow">
    <PageHeader title={t('sharing.receive')} />
    <Paper className="pairing-panel">
      <Stack gap="lg">
        <Group wrap="nowrap">
          <ServiceIcon web={!!single?.web_url} />
          <div className="row-content">
            <Text size="sm" c="dimmed">{t('service.from', { device: provider })}</Text>
            <Text fw={600} size="lg">{name}</Text>
            <Text size="sm" c="dimmed">{adapter ? adapter.id : endpoints.map((item) =>
              [item.name, formatEndpoint(item.port, item.protocol)].filter(Boolean).join(' ')).join(t('common.separator')) || t('entry.waiting')}</Text>
          </div>
        </Group>
        <Text size="sm">{[offer.already_authorized && t('sharing.authorized'),
          expires ? t('sharing.until', { time: formats.dateTime(expires) }) : t('sharing.permanent')].filter(Boolean).join(' · ')}</Text>
        <ErrorNotice error={error} />
        <Stack gap="xs">
          <Button loading={join.isPending} onClick={() => join.mutate({ peer_id, service_id: id, name, device: provider, endpoints, invitation })}>
            {open ? t('sharing.open') : copy ? t('sharing.copy') : adapter ? t('sharing.guide') : t('entry.connect')}
          </Button>
          <Button variant="subtle" color="gray" disabled={join.isPending} onClick={onCancel}>{t('common.cancel')}</Button>
        </Stack>
      </Stack>
    </Paper>
    {dialogs}
  </div>;
}
