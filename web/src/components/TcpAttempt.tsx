import { Group, SimpleGrid, Stack, Text } from '@mantine/core';
import { useTranslation } from 'react-i18next';
import { ApiError, errorText } from '../api/client';
import type { LinkHistory } from '../api/types';
import { formats } from '../i18n';
import { tcpDetails } from '../linkMonitor';
import { formatLatency, interfaceLabel } from '../servicePresentation';

function nextStep(code?: string) {
  switch (code) {
    case 'TCP_NO_ADDRESS': return 'monitor.checkAddress';
    case 'TCP_BIND_FAILED': return 'monitor.checkBind';
    case 'TCP_DIAL_FAILED': case 'TCP_ACCEPT_FAILED': return 'monitor.checkFirewall';
    case 'TCP_SIGNAL_TIMEOUT': case 'TCP_HANDSHAKE_FAILED': case 'TCP_VALIDATION_FAILED': return 'monitor.checkPeer';
  }
}

export function TcpAttempt({ history }: { history: LinkHistory }) {
  const { t } = useTranslation();
  const { tcp_attempt: attempt, tcp_carrier: carrier } = history;
  if (!attempt) return <Text size="xs" c="dimmed">
    {carrier === 'idle' ? t('tcp.none') : t(`monitor.carrier_${carrier}`)}
  </Text>;
  const { source, ip_version, at, local_egress, stage, error } = attempt;
  const { timings, families } = tcpDetails(attempt, carrier);
  const detail = [t(`tcp.${source}`), ip_version && 'IPv' + ip_version, interfaceLabel(local_egress, true)].filter(Boolean).join(' · ');
  const hint = nextStep(error?.code);
  const result = error ? errorText(new ApiError(0, error)) : t(`tcp.${stage}`);
  return <Stack gap="xs" className="tcp-attempt">
    <Stack gap={2}>
      <Text size="xs" c="dimmed">{t('tcp.recent', { time: formats.access(at) })} · {detail}</Text>
      <Text size="sm" fw={500} c={error ? 'orange' : undefined}>{result}</Text>
      {error && (carrier === 'ready' || hint) && <Text size="xs" c="dimmed">
        {carrier === 'ready' ? t('monitor.carrier_ready') : hint && t(hint)}
      </Text>}
    </Stack>
    {!!timings.length && <SimpleGrid minColWidth={120} spacing="xs" verticalSpacing={4}>
      {timings.map(({ label, ms }) => <div key={label}>
        <Text size="xs" c="dimmed">{t(`monitor.${label}`)}</Text>
        <Text size="sm" fw={500}>{formatLatency(ms)}</Text>
      </div>)}
    </SimpleGrid>}
    {!!families.length && <Stack gap={4}>
      {families.map((family) => <Group key={family.ip_version} gap="xs" align="baseline" wrap="nowrap">
        <Text size="xs" fw={500}>IPv{family.ip_version}</Text>
        <Text size="xs" c="dimmed" className="row-content">
          {family.error ? errorText(new ApiError(0, family.error)) : family.superseded ? t('monitor.tcpSuperseded') : t(`tcp.${family.stage}`)}
        </Text>
        <Text size="xs" textWrap="nowrap">{formatLatency(family.elapsed_ms)}</Text>
      </Group>)}
    </Stack>}
  </Stack>;
}
