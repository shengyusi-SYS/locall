import { Group, SimpleGrid, Stack, Text } from '@mantine/core';
import { useTranslation } from 'react-i18next';
import { businessErrorText } from '../api/client';
import type { LinkHistory } from '../api/types';
import { formats, tcpAdvice } from '../i18n';
import { tcpTimings } from '../linkMonitor';
import { formatLatency, interfaceLabel } from '../servicePresentation';

export function TcpAttempt({ carrier, attempt }: {
  carrier: LinkHistory['tcp_carrier'] | 'only';
  attempt: LinkHistory['tcp_attempt'];
}) {
  const { t } = useTranslation();
  const current = t(`monitor.carrier_${carrier}`);
  if (!attempt) return <Text size="xs" c="dimmed">{current}</Text>;
  const { source, ip_version, at, local_egress, stage, error, families } = attempt;
  const timings = tcpTimings(attempt.timings);
  const single = families.length === 1 ? families[0] : undefined;
  const family = ip_version ?? attempt.requested_ip_version ?? single?.ip_version;
  const counts = ({ dial_count, refused_count, bind_failures }: typeof families[number]) => [
    dial_count && `${t('monitor.tcpDials')} ${dial_count}`,
    refused_count && `${t('monitor.tcpRefused')} ${refused_count}`,
    bind_failures && `${t('monitor.tcpBindFailures')} ${bind_failures}`,
  ].filter(Boolean).join(' · ');
  const action = attempt.retried ? t('monitor.tcpReplaced') : attempt.reused ? t('monitor.tcpReused') : null;
  const sourceLabel = source === 'advertised' ? t('monitor.tcpAdvertised') : t(`tcp.${source}`);
  const sourceDetail = attempt.listener_port ? `${sourceLabel} ${attempt.listener_port}` : sourceLabel;
  const detail = [sourceDetail, family && 'IPv' + family, single && counts(single), action, interfaceLabel(local_egress, true)].filter(Boolean).join(' · ');
  const hint = tcpAdvice(error?.code);
  const result = error ? businessErrorText(error) : t(`tcp.${stage}`);
  return <Stack gap="xs" className="tcp-attempt">
    <Stack gap={2}>
      <Group gap="xs" justify="space-between" align="baseline">
        <Text size="sm" fw={500}>{current}</Text>
        <Text size="xs" c="dimmed">{t('tcp.recent', { time: formats.access(at) })}</Text>
      </Group>
      <Text size="xs" c="dimmed">{detail}</Text>
      {(error || stage !== 'ready' || carrier !== 'ready') &&
        <Text size="sm" fw={500} c={error ? 'orange' : undefined}>{result}</Text>}
      {attempt.inferred_port && <Text size="xs" c="dimmed">{t('monitor.tcpInferred')}</Text>}
      {hint && <Text size="xs" c="dimmed">{hint}</Text>}
    </Stack>
    {!!timings.length && <SimpleGrid minColWidth={120} spacing="xs" verticalSpacing={4}>
      {timings.map(({ label, ms }) => <div key={label}>
        <Text size="xs" c="dimmed">{t(`monitor.${label}`)}</Text>
        <Text size="sm" fw={500}>{formatLatency(ms)}</Text>
      </div>)}
    </SimpleGrid>}
    {families.length > 1 && <Stack gap={4}>
      {families.map((family) => <Group key={family.ip_version} gap="xs" align="baseline" wrap="nowrap">
        <Text size="xs" fw={500}>IPv{family.ip_version}</Text>
        <Text size="xs" c="dimmed" className="row-content">
          {[family.error ? businessErrorText(family.error) : family.superseded ? t('monitor.tcpSuperseded') : t(`tcp.${family.stage}`),
            counts(family)].filter(Boolean).join(' · ')}
        </Text>
        <Text size="xs" textWrap="nowrap">{formatLatency(family.elapsed_ms)}</Text>
      </Group>)}
    </Stack>}
  </Stack>;
}
