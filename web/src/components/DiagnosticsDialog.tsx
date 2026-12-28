import { useTranslation } from 'react-i18next';
import { Accordion, Button, Code, Group, Stack, Text } from '@mantine/core';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { IconRefresh } from '@tabler/icons-react';
import { Link } from 'react-router-dom';
import { api, businessErrorText, read } from '../api/client';
import { setForwarding } from '../api/queries';
import type { components } from '../api/schema';
import { capabilities } from '../capabilities';
import { deviceLabels } from '../deviceNames';
import { t } from '../i18n';
import { localServiceIssue, serviceUrl } from '../serviceCatalog';
import { activeFlows, entryPresentation } from '../servicePresentation';
import { ErrorNotice, FormModal, LoadingRows, ObjectError, StatusBadge, useCommand } from './shared';

type Diagnostics = components['schemas']['Diagnostics'];

function connectionSummary(node: Diagnostics['node']) {
  const links = [...node.connections, ...node.service_connections];
  const devices = new Set(links.filter(({ state }) => state === 'connected' || state === 'degraded').map((link) => link.peer_id));
  const flows = node.service_connections.reduce((total, link) => total + activeFlows(link), 0);
  return t('settings.summary', { devices: devices.size, flows });
}

function diagnosticIssues({ node, devices, services, entries }: Diagnostics) {
  const issues: { name: string; reason: string; url: string; action: string }[] = [];
  if (node.runtime !== 'running') return issues;
  const peers = new Map(deviceLabels(devices, node.connections).map((option) => [option.value, option]));
  const disconnected = new Set<string>();
  const groupIssues = new Set<string>();
  for (const entry of entries) {
    if (!entry.enabled) continue;
    const peer = peers.get(entry.peer_id);
    const device = peer?.label ?? entry.peer_id.slice(0, 8);
    const { issue: reason, action } = entryPresentation(entry, node);
    if (!reason) continue;
    if (action === 'device') {
      if (disconnected.has(entry.peer_id)) continue;
      disconnected.add(entry.peer_id);
      const error = peer?.connection?.last_error;
      issues.push({ name: device, reason: error ? businessErrorText(error) : reason,
        url: `/devices/${entry.peer_id}`, action: t('device.view') });
    } else {
      if (entry.adapter_id) {
        const group = `${entry.peer_id}/${entry.service_id}/${reason}`;
        if (groupIssues.has(group)) continue;
        groupIssues.add(group);
      }
      const address = entry.protocol === 'udp' ? `UDP ${entry.listen_addr}` : entry.listen_addr;
      const name = [device, entry.service_name, !entry.adapter_id && address].filter(Boolean).join(' · ');
      issues.push({ name, reason, url: serviceUrl(entry.peer_id, entry.service_id, 'outgoing'), action: t('entry.view') });
    }
  }
  for (const service of services) {
    const { issue } = localServiceIssue(service);
    if (issue) issues.push({ name: service.name, reason: issue, url: `/?service=${service.id}`, action: t('service.view') });
  }
  for (const link of node.service_connections) {
    if (link.direction !== 'incoming' || !link.last_attempt?.error) continue;
    const service = services.find((item) => item.id === link.service_id);
    if (!service || service.enabled === false) continue;
    const name = [service.name, peers.get(link.peer_id)?.label].filter(Boolean).join(' · ');
    const reason = t('settings.lastError', { error: businessErrorText(link.last_attempt.error) });
    issues.push({ name, reason, url: `/?service=${service.id}&peer=${link.peer_id}`, action: t('settings.viewShare') });
  }
  return issues;
}

export function DiagnosticsDialog({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const diagnostics = useQuery({ queryKey: ['diagnostics'], queryFn: () => read(api.GET('/api/v1/diagnostics')), staleTime: 0 });
  const report = diagnostics.data;
  const node = report?.node;
  const json = report && JSON.stringify(report, null, 2);
  const client = useQueryClient();
  const start = useCommand(() => setForwarding(client, true));
  const exportDiagnostics = useMutation({ mutationFn: (content: string) => capabilities.exportText(
    content, 'locall-diagnostics.json', t('settings.report'),
  ) });
  return <FormModal opened onClose={onClose} title={t('settings.forwarding')} submitting={exportDiagnostics.isPending}>
    <Stack gap="lg">
      <ErrorNotice error={diagnostics.error ?? start.error ?? exportDiagnostics.error} />
      {diagnostics.isPending ? <LoadingRows /> : report && node && <>
        <Stack gap="xs">
          <Group justify="space-between" wrap="nowrap">
            <Text fw={600} className="row-content">{node.name}</Text><StatusBadge state={node.runtime} />
          </Group>
          <ObjectError error={node.last_error} />
          {node.runtime === 'running' && <Text size="sm" c="dimmed">{connectionSummary(node)}</Text>}
          {(node.runtime === 'stopped' || node.runtime === 'failed') && <Button variant="light" loading={start.isPending} onClick={() => start.mutate(undefined)}>
            {node.runtime === 'failed' ? t('node.retry') : t('node.start')}
          </Button>}
        </Stack>
        {diagnosticIssues(report).map(({ name, reason, url, action }) => <Group gap="xs" wrap="nowrap" key={`${url}/${name}/${reason}`}>
          <div className="row-content"><Text size="sm" fw={500}>{name}</Text><Text size="xs" c="orange" mt={2}>{reason}</Text></div>
          <Button component={Link} variant="subtle" to={url} state={{ back: true }} px="xs">{action}</Button>
        </Group>)}
        <Accordion variant="separated"><Accordion.Item value="export">
          <Accordion.Control>{t('settings.preview')}</Accordion.Control>
          <Accordion.Panel><Code block mah="16rem" style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere' }}>
            {json}
          </Code></Accordion.Panel>
        </Accordion.Item></Accordion>
      </>}
      <Group justify="space-between">
        <Button variant="default" leftSection={<IconRefresh size={16} />} loading={diagnostics.isFetching}
          onClick={() => void diagnostics.refetch()}>{t('common.refresh')}</Button>
        {json && <Button onClick={() => exportDiagnostics.mutate(json)} loading={exportDiagnostics.isPending}>
          {window.locallHost?.shareText ? t('settings.share') : t('settings.export')}
        </Button>}
      </Group>
    </Stack>
  </FormModal>;
}
