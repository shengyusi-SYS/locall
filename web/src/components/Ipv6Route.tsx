import { Group, Stack, Text } from '@mantine/core';
import { IconChevronRight } from '@tabler/icons-react';
import { useTranslation } from 'react-i18next';
import type { LinkHistory } from '../api/types';

export function Ipv6Route({ route }: { route: NonNullable<LinkHistory['ipv6_route']> }) {
  const { t } = useTranslation();
  const { gateway_count, next_hop, prefix, routers } = route;
  const match = prefix?.next_hop_advertises;
  return <Stack gap={6} className="ipv6-route">
    <Group gap={6} justify="space-between" align="baseline">
      <Text size="sm" fw={500}>{t('monitor.ipv6Route')} · {route.interface}</Text>
      {gateway_count != null && <Text size="xs" c="dimmed">{t('monitor.gateways')} {gateway_count}</Text>}
    </Group>
    {(next_hop || prefix) && <dl>
      {next_hop && <><dt>{t('monitor.nextHop')}</dt><dd className="mono">{next_hop}</dd></>}
      {prefix && <>
        <dt>{t(prefix.from_socket ? 'monitor.sourcePrefix' : 'monitor.interfacePrefix')}</dt>
        <dd className="mono">{prefix.network}</dd>
      </>}
    </dl>}
    {match != null && <Text size="sm" c={match ? 'dimmed' : 'orange'} fw={match ? 400 : 500}>
      {t(match ? 'monitor.prefixMatch' : 'monitor.prefixMismatch')}
    </Text>}
    {routers.length > 0 && <details className="inline-details">
      <summary><IconChevronRight size={15} stroke={1.7} aria-hidden />
        {t('monitor.routers')} ({routers.length})
      </summary>
      <Stack gap="xs">
        {routers.map(({ address, prefixes }) => <Stack key={address} gap={2}>
          <Group gap={6} align="baseline">
            <span className="mono">{address}</span>
            {address === next_hop && <Text size="xs" c="var(--accent)">{t('monitor.nextHop')}</Text>}
          </Group>
          {prefixes.length ? <Group gap="0 8px" align="baseline">
            <Text c="dimmed" size="xs">{t('monitor.advertisedPrefixes')}</Text>
            {prefixes.map((network) => <span className="mono" key={network}>{network}</span>)}
          </Group> : <Text c="dimmed" size="xs">{t('monitor.noPublicPrefix')}</Text>}
        </Stack>)}
      </Stack>
    </details>}
  </Stack>;
}
