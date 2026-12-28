import { useTranslation } from 'react-i18next';
import { Accordion, Button, Group, Stack, Text } from '@mantine/core';
import { queryOptions, useQuery } from '@tanstack/react-query';
import { IconLink } from '@tabler/icons-react';
import { api, read } from '../api/client';
import type { components } from '../api/schema';
import { deviceLabels } from '../deviceNames';
import { formats, t } from '../i18n';
import { ErrorNotice, SectionHeader, useConfirmation } from './shared';

type ShareLink = components['schemas']['ShareLink'];

export function shareLinksQuery(service_id: string) {
  return queryOptions({
    queryKey: ['share-links', service_id], refetchInterval: 5000,
    queryFn: () => read(api.GET('/api/v1/share-links', { params: { query: { service_id } } })),
  });
}

// Claims count devices that have used the link, including ones whose access was revoked.
export function shareLinkStatus(link: ShareLink) {
  const { claims, max_devices: limit, closed, ended } = link;
  if (ended) return { title: t('sharing.closed'), timing: '' };
  const timing = closed
    ? link.expires_at ? t('sharing.until', { time: formats.access(link.expires_at) }) : t('sharing.permanent')
    : t(link.expires_at ? 'sharing.deadline' : 'sharing.claimBy', { time: formats.access(link.claim_until) });
  if (limit === 1) {
    const title = claims[0]?.active ? t('sharing.claimed', { device: claims[0].name })
      : closed ? t('sharing.closed') : t('sharing.waiting');
    return { title, timing };
  }
  const progress = t('sharing.progress', { claimed: claims.length, limit });
  const status = claims.length >= limit ? t('sharing.full') : closed ? t('sharing.stopped')
    : !claims.length ? t('sharing.waiting') : '';
  return { title: [progress, status].filter(Boolean).join(' · '), timing };
}

export function StopClaims({ link, confirm }: { link: ShareLink; confirm: ReturnType<typeof useConfirmation>['confirm'] }) {
  const { t } = useTranslation();
  if (link.max_devices === 1 || link.closed) return null;
  return <Button variant="subtle" onClick={() => confirm({
    title: t('sharing.stopTitle'), label: t('sharing.stop'),
    description: link.claims.some((claim) => claim.active) ? t('sharing.stopHint') : t('sharing.endLink'),
    action: () => read(api.POST('/api/v1/share-links/{link_id}/close', { params: { path: { link_id: link.id } } })),
  })}>{t('sharing.stop')}</Button>;
}

export function ShareLinks({ serviceId }: { serviceId: string }) {
  const { t } = useTranslation();
  const links = useQuery(shareLinksQuery(serviceId));
  const { confirm, dialog } = useConfirmation();
  const active = links.data?.filter((link) => !link.ended && (!link.closed || link.claims.some((claim) => claim.active)));
  if (!active?.length) return <ErrorNotice error={links.error} />;
  return <section>
    <SectionHeader title={t('sharing.links')} count={active.length} />
    <ErrorNotice error={links.error} />
    <Accordion variant="filled" className="connections">
      {active.map((link) => {
        const { title, timing } = shareLinkStatus(link);
        const group = link.max_devices > 1;
        const claims = deviceLabels(link.claims);
        const recipients = claims.filter(({ device }) => device.active).map(({ label }) => label);
        const path = { link_id: link.id };
        return <Accordion.Item key={link.id} value={link.id}>
          <Accordion.Control icon={<IconLink size={18} />}>
            <Text span fw={500} size="sm">{title}</Text>
            <Text component="span" display="block" size="xs" c="dimmed">
              {active.length > 1 && <>{t('sharing.created', { time: formats.time(link.created_at) })} · </>}{timing}
            </Text>
          </Accordion.Control>
          <Accordion.Panel>
            <Stack gap="sm">
              {group && claims.map(({ device: claim, value: peer_id, label }) =>
                <Group key={peer_id} gap="xs" wrap="nowrap" justify="space-between">
                  <div className="row-content">
                    <Text size="sm" fw={500}>{label}</Text>
                    <Text size="xs" c="dimmed">{formats.access(claim.claimed_at)}</Text>
                  </div>
                  {claim.active ? <Button variant="subtle" color="red" onClick={() => confirm({
                    title: t('sharing.revokeTitle', { device: label }), label: t('sharing.revoke'),
                    description: t('sharing.revokeHint'),
                    action: () => read(api.DELETE('/api/v1/share-links/{link_id}/claims/{peer_id}', { params: { path: { ...path, peer_id } } })),
                  })}>{t('sharing.revoke')}</Button> : <Text size="xs" c="dimmed">{t('sharing.revoked')}</Text>}
                </Group>)}
              <Group gap="xs" justify="flex-end">
                <StopClaims link={link} confirm={confirm} />
                {(!group || recipients.length > 0) && <Button variant="subtle" color="red" onClick={() => confirm({
                  title: t('sharing.endTitle'), label: t('sharing.end'),
                  description: recipients.length ? t('sharing.endDevice', { device: recipients.join(t('common.separator')) })
                    : t('sharing.endLink'),
                  action: () => read(api.DELETE('/api/v1/share-links/{link_id}', { params: { path } })),
                })}>{t('sharing.end')}</Button>}
              </Group>
            </Stack>
          </Accordion.Panel>
        </Accordion.Item>;
      })}
    </Accordion>
    {dialog}
  </section>;
}
