import { useTranslation } from 'react-i18next';
import { Button, Group, Menu, Text } from '@mantine/core';
import { IconArrowsExchange, IconCheck, IconChevronDown, IconPin, IconRoute } from '@tabler/icons-react';
import type { LinkHistory, OpenPath, PathAction, PathStrategy } from '../api/types';

interface ActionProps {
  pending?: PathAction;
  run: (action: PathAction) => void;
}

const strategies = {
  latency: 'monitor.preferLatency', bandwidth: 'monitor.preferBandwidth',
  direct: 'monitor.preferDirect', tcp: 'monitor.preferTcp', relay: 'monitor.preferRelay',
} as const satisfies Record<PathStrategy, string>;

export function StrategyMenu({ value, pending, run }: {
  value: PathStrategy;
} & ActionProps) {
  const { t } = useTranslation();
  return <Menu position="bottom-start" width={288}>
    <Menu.Target>
      <Button className="link-strategy" size="sm" variant="default" disabled={!!pending}
        loading={pending?.action === 'prefer'}
        leftSection={<IconRoute size={16} />} rightSection={<IconChevronDown size={14} />}>
        {t(strategies[value])}
      </Button>
    </Menu.Target>
    <Menu.Dropdown>
      <Menu.Label>{t('monitor.strategy')}</Menu.Label>
      {(Object.keys(strategies) as PathStrategy[]).map((strategy) =>
        <Menu.Item key={strategy} rightSection={value === strategy && <IconCheck size={16} />}
          fw={value === strategy ? 600 : undefined} onClick={() => value !== strategy && run({ action: 'prefer', strategy })}>
          {t(strategies[strategy])}
          {strategy === 'latency' && <Text component="span" size="xs" c="dimmed" ms="xs">{t('monitor.recommended')}</Text>}
        </Menu.Item>)}
    </Menu.Dropdown>
  </Menu>;
}

export function PathButtons({ path, pending, run, pinned, canPin }: {
  path: OpenPath; pinned: boolean; canPin: boolean;
} & ActionProps) {
  const { t } = useTranslation();
  const path_id = path.id;
  const active = pending && 'path_id' in pending && pending.path_id === path_id;
  const pin = () => run({ action: 'pin', path_id });
  const select = () => run({ action: 'select', path_id });
  return <Group gap={4} className="path-buttons">
    <Button size="compact-sm" variant="subtle" disabled={!!pending} loading={active && pending.action === 'probe'}
      onClick={() => run({ action: 'probe', path_id })}>{t('monitor.probe')}</Button>
    {path.selected ? canPin && !pinned && <Button size="compact-sm" variant="subtle" leftSection={<IconPin size={15} />}
      disabled={!!pending} loading={active && pending.action === 'pin'} onClick={pin}>{t('monitor.pin')}</Button>
      : <Menu position="bottom-end" width={210}>
        <Menu.Target>
          <Button size="compact-sm" variant="light" rightSection={<IconChevronDown size={14} />}
            disabled={!!pending} loading={active && pending.action !== 'probe'}>{t('monitor.switch')}</Button>
        </Menu.Target>
        <Menu.Dropdown>
          <Menu.Label>{t('monitor.bothWays')}</Menu.Label>
          <Menu.Item leftSection={<IconArrowsExchange size={17} />} onClick={select}>{t('monitor.temporarySwitch')}</Menu.Item>
          {canPin && !pinned && <Menu.Item leftSection={<IconPin size={17} />} onClick={pin}>{t('monitor.switchPin')}</Menu.Item>}
        </Menu.Dropdown>
      </Menu>}
  </Group>;
}

export function TryPathMenu({ mode, freshPort, pending, run }: {
  mode: NonNullable<LinkHistory['routing']>['mode']; freshPort: boolean;
} & ActionProps) {
  const { t } = useTranslation();
  return <Menu position="bottom-end" width={215}>
    <Menu.Target>
      <Button size="compact-sm" variant="light" disabled={!!pending} loading={pending?.action.startsWith('try_')}
        rightSection={<IconChevronDown size={14} />}>{t('monitor.tryPath')}</Button>
    </Menu.Target>
    <Menu.Dropdown>
      {(mode === 'auto' || mode === 'tcp') && <>
        <Menu.Item onClick={() => run({ action: 'try_tcp' })}>TCP · {t('common.auto')}</Menu.Item>
        <Menu.Item onClick={() => run({ action: 'try_tcp6' })}>TCP · IPv6</Menu.Item>
        <Menu.Item onClick={() => run({ action: 'try_tcp4' })}>TCP · IPv4</Menu.Item>
      </>}
      {(mode === 'auto' || mode === 'udp') && <>
        <Menu.Item onClick={() => run({ action: 'try_udp6' })}>UDP · IPv6</Menu.Item>
        <Menu.Item onClick={() => run({ action: 'try_udp4' })}>UDP · IPv4</Menu.Item>
        {freshPort && <Menu.Item onClick={() => run({ action: 'try_udp_new' })}>UDP · {t('monitor.newPort')}</Menu.Item>}
      </>}
      {(mode === 'auto' || mode === 'relay') &&
        <Menu.Item onClick={() => run({ action: 'try_relay' })}>{t('link.relay')}</Menu.Item>}
    </Menu.Dropdown>
  </Menu>;
}
