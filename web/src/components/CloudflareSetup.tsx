import { useState } from 'react';
import { useTranslation } from 'react-i18next';
import { Button, CopyButton, Divider, Group, MultiSelect, Stack, Text, TextInput } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useQuery } from '@tanstack/react-query';
import { IconCopy, IconExternalLink } from '@tabler/icons-react';
import { devicesQuery } from '../api/queries';
import { capabilities } from '../capabilities';
import { deployUrl, workerOrigin } from '../cloudflare';
import { deviceLabels } from '../deviceNames';
import { ErrorNotice, FormModal } from './shared';

export function CloudflareSetup({ deviceId, useHybrid, onAdd, onClose }: {
  deviceId: string; useHybrid: boolean; onAdd: (origin: string) => void; onClose: () => void;
}) {
  const { t } = useTranslation();
  const devices = useQuery(devicesQuery);
  const [selected, setSelected] = useState<string[]>([]);
  const [address, setAddress] = useState('');
  const origin = workerOrigin(address);
  const peers = deviceLabels((devices.data ?? []).filter((device) => !device.guest));
  const allow = [deviceId, ...peers.filter(p => selected.includes(p.value)).map(p => p.value)].join(',');
  return <FormModal title={t('network.cloudflare')} opened onClose={onClose}>
    <Stack gap="lg">
      <Stack gap="sm">
        <MultiSelect label={t('network.allowlist')} description={t('network.includeLocal')}
          placeholder={t('network.selectPeers')} value={selected} onChange={setSelected} searchable
          data={peers.map(({ value, label }) => ({ value, label }))}
          nothingFoundMessage={t('network.unpaired')} disabled={devices.isPending} />
        <ErrorNotice error={devices.error} />
        <Text size="sm">{t('network.secretHint')}</Text>
        <Group gap="xs">
          <CopyButton value={allow}>{({ copied, copy }) =>
            <Button variant="default" onClick={copy} leftSection={<IconCopy size={16} />}>
              {copied ? t('common.copied') : t('network.copyAllow')}
            </Button>}
          </CopyButton>
          <Button component="a" href={deployUrl} target="_blank" rel="noopener noreferrer"
            rightSection={<IconExternalLink size={16} />} onClick={(event) => {
              if (!window.locallHost?.openUrl) return;
              event.preventDefault();
              void capabilities.openUrl(deployUrl).catch(() =>
                notifications.show({ color: 'red', message: t('service.openFailed') }));
            }}>{t('network.deploy')}</Button>
        </Group>
      </Stack>
      <Divider />
      <Stack gap="sm">
        <TextInput label={t('network.worker')} description={useHybrid ? t('network.addHybrid') : t('network.addHint')}
          placeholder="https://locall-relay.example.workers.dev" autoComplete="off" autoCapitalize="off" spellCheck={false}
          value={address} onChange={event => setAddress(event.currentTarget.value)}
          error={address.trim() && !origin ? t('network.invalidWorker') : null}
          onKeyDown={event => {
            if (event.key === 'Enter') { event.preventDefault(); if (origin) onAdd(origin); }
          }} />
        <Group justify="flex-end">
          <Button variant="light" disabled={!origin} onClick={() => origin && onAdd(origin)}>{t('network.addWorker')}</Button>
        </Group>
      </Stack>
    </Stack>
  </FormModal>;
}
