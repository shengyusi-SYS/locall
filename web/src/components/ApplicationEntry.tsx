import { useTranslation } from 'react-i18next';
import { channelName, messageText } from '../i18n';
import { Accordion, Group, Stack, Text } from '@mantine/core';
import type { ReactNode } from 'react';
import type { ReceivedService } from '../serviceCatalog';
import { entryAddress, formatEndpoint } from '../servicePresentation';
import { SectionHeader } from './shared';

export function ApplicationEntry({ service, title, actions, issue, ready }: {
  service: ReceivedService; title: string; actions: ReactNode; issue?: string; ready: boolean;
}) {
  const { t } = useTranslation();
  const { primary, remote, entries, adapterId } = service;
  const controls = <Group gap={2} className="row-actions">{actions}</Group>;
  const channels = remote?.endpoints.map((ep) => ({
    id: ep.id, name: ep.name ?? ep.channel, target: formatEndpoint(ep.port, ep.protocol),
    issue: entries.find((entry) => entry.endpoint_id === ep.id)?.last_error?.message,
  })) ?? entries.map((entry) => ({
    id: entry.endpoint_id, name: entry.endpoint_name,
    target: formatEndpoint(entry.listen_addr.slice(entry.listen_addr.lastIndexOf(':') + 1), entry.protocol),
    issue: entry.last_error?.message,
  }));
  return <section>
    <SectionHeader title={primary ? title : service.summary.status || title} action={!primary && controls} />
    {primary && <Group gap="xs" justify="space-between" className="endpoint-line">
      <Stack gap={4} className="row-content" miw="9rem">
        <Text className="mono" size="sm" fw={500}>{entryAddress(primary)}</Text>
        {issue && <Text size="xs" c={primary.enabled ? 'orange' : 'dimmed'}>
          {primary.access === 'group_conflict' && primary.last_error ? messageText(primary.last_error.message) : issue}
        </Text>}
      </Stack>
      {controls}
    </Group>}
    {primary && ready && (adapterId === 'sunshine'
      ? <Text size="sm" c="dimmed" mb="xs" style={{ overflowWrap: 'anywhere' }}>{primary.discovered
        ? t('app.moonlight', { name: service.summary.name })
        : t('app.manual')}</Text>
      : primary.discovered && <Text size="sm" c="dimmed" mb="xs">{t('app.published')}</Text>)}
    <Accordion className="connections">
      <Accordion.Item value="channels">
        <Accordion.Control>{t('app.channels', { count: channels.length })}</Accordion.Control>
        <Accordion.Panel><Stack gap="xs">
          {channels.map((channel) => <div key={channel.id}>
            <Group justify="space-between" wrap="nowrap">
              <Text size="sm" className="row-content">{channelName(adapterId, channel.name)}</Text>
              <Text size="sm" c="dimmed" className="mono">{channel.target}</Text>
            </Group>
            {!issue && channel.issue && <Text size="xs" c="orange">{messageText(channel.issue)}</Text>}
          </div>)}
        </Stack></Accordion.Panel>
      </Accordion.Item>
    </Accordion>
  </section>;
}
