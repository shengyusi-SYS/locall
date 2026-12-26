import { useTranslation } from 'react-i18next';
import { t } from '../i18n';
import { useState } from 'react';
import { Accordion, Button, Code, FileButton, Group, Stack, Text, TextInput, Title, UnstyledButton } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useMutation, useQuery } from '@tanstack/react-query';
import { IconChevronRight, IconFileImport } from '@tabler/icons-react';
import { ApiError, api, read } from '../api/client';
import { adaptersQuery, servicesQuery } from '../api/queries';
import type { AdapterPackage, InstalledAdapter } from '../api/types';
import { capabilities } from '../capabilities';
import { adapterVersion } from '../servicePresentation';
import { AdapterPreview } from './ApplicationTemplate';
import { ServiceForm } from './ServiceControls';
import { CopyValue, ErrorNotice, FormModal, LoadingRows, useCommand, useConfirmation } from './shared';

async function previewPackage(source: File | string): Promise<AdapterPackage> {
  if (typeof source === 'string') return read(api.POST('/api/v1/adapters/fetch', { body: { url: source } }));
  if (source.size > 1024 * 1024) throw new ApiError(400, { code: 'INVALID_ARGUMENT', message: t('adapter.tooLarge') });
  const invalid = new ApiError(400, { code: 'INVALID_ARGUMENT', message: t('adapter.invalid') });
  let pkg: AdapterPackage;
  try { pkg = JSON.parse(await source.text()); } catch { throw invalid; }
  // Check the fields used in the preview. The host validates the package on install.
  if (!pkg || ![pkg.id, pkg.name, pkg.version].every((field) => typeof field === 'string') || !Number.isInteger(pkg.base_port)
    || ![pkg.discovery, pkg.provider_script, pkg.client_script].every((field) => field == null || typeof field === 'string')
    || !Array.isArray(pkg.channels) || !pkg.channels.every((channel) => channel && typeof channel.name === 'string'
      && typeof channel.key === 'string' && ['udp', 'tcp'].includes(channel.protocol) && Number.isInteger(channel.offset ?? 0))) {
    throw invalid;
  }
  return pkg;
}

function PackageContents({ pkg }: { pkg: AdapterPackage }) {
  const { t } = useTranslation();
  return <>
    <AdapterPreview adapter={pkg} expanded />
    {(pkg.provider_script || pkg.client_script) && <Accordion variant="filled">
      {([[t('adapter.provider'), pkg.provider_script], [t('adapter.client'), pkg.client_script]] as const).map(([role, source]) =>
        source && <Accordion.Item key={role} value={role}>
          <Accordion.Control>{t('adapter.viewScript', { role })}</Accordion.Control>
          <Accordion.Panel><Code block mah="36dvh" style={{ whiteSpace: 'pre-wrap', overflowWrap: 'anywhere', overflow: 'auto' }}>
            {source}
          </Code></Accordion.Panel>
        </Accordion.Item>)}
    </Accordion>}
  </>;
}

function ImportAdapter({ installed, onClose, onInstalled }: {
  installed: InstalledAdapter[]; onClose: () => void; onInstalled: (digest: string) => void;
}) {
  const { t } = useTranslation();
  const [url, setUrl] = useState('');
  const preview = useMutation({ mutationFn: previewPackage });
  const pkg = preview.data;
  const affected = installed.filter((item) => item.id === pkg?.id).flatMap((item) => item.services);
  const install = useCommand(async (body: AdapterPackage) => {
    const saved = await read(api.POST('/api/v1/adapters', { body }));
    if (affected.length) onInstalled(saved.digest);
    else {
      notifications.show({ message: t('adapter.installed', { name: saved.name, version: adapterVersion(saved) }) });
      onClose();
    }
  });
  return <FormModal opened title={pkg ? t('adapter.installTitle') : t('adapter.import')} onClose={onClose} submitting={install.isPending}>
    {pkg ? <Stack style={{ overflowWrap: 'anywhere' }}>
      <div><Text fw={600}>{pkg.name} · {pkg.version}</Text>
        <Text size="xs" c="dimmed">{pkg.id} · {typeof preview.variables === 'string' ? preview.variables : preview.variables?.name}</Text>
      </div>
      <PackageContents pkg={pkg} />
      {affected.length > 0 && <Text size="sm">{t('adapter.oldVersion', { services: affected.join(t('common.separator')) })}</Text>}
      <ErrorNotice error={install.error} />
      <Group className="form-actions" justify="flex-end">
        <Button variant="subtle" color="gray" disabled={install.isPending} onClick={() => { preview.reset(); install.reset(); }}>{t('common.chooseAgain')}</Button>
        <Button loading={install.isPending} onClick={() => install.mutate(pkg)}>{t('adapter.install')}</Button>
      </Group>
    </Stack> : <form onSubmit={(event) => {
      event.preventDefault();
      if (!preview.isPending && url.trim()) preview.mutate(url.trim());
    }}><Stack>
      <FileButton accept=".json,application/json" onChange={(file) => file && preview.mutate(file)}>
        {(props) => <Button {...props} variant="light" leftSection={<IconFileImport size={16} />}
          disabled={preview.isPending} loading={preview.isPending && typeof preview.variables !== 'string'}>{t('adapter.file')}</Button>}
      </FileButton>
      <Group gap="xs" align="end" wrap="nowrap">
        <TextInput className="row-content" type="url" label={t('adapter.link')} placeholder="https://" value={url}
          disabled={preview.isPending} onChange={(event) => setUrl(event.currentTarget.value)} />
        <Button type="submit" disabled={!url.trim() || preview.isPending}
          loading={preview.isPending && typeof preview.variables === 'string'}>{t('adapter.preview')}</Button>
      </Group>
      <ErrorNotice error={preview.error} />
    </Stack></form>}
  </FormModal>;
}

function InstalledDetails({ item, installed, onClose }: {
  item: InstalledAdapter; installed: InstalledAdapter[]; onClose: () => void;
}) {
  const { t } = useTranslation();
  const [editing, setEditing] = useState<string>();
  const alternatives = installed.filter((pkg) => pkg.id === item.id && pkg.digest !== item.digest && pkg.services.length);
  const services = useQuery({ ...servicesQuery, enabled: !!alternatives.length });
  const candidates = services.data?.filter((service) => alternatives.some((pkg) => pkg.digest === service.adapter?.digest));
  const selected = candidates?.find((service) => service.id === editing);
  const params = { path: { digest: item.digest } };
  const contents = useQuery({
    queryKey: ['adapter', item.digest], queryFn: () => read(api.GET('/api/v1/adapters/{digest}', { params })),
  });
  const download = useMutation({ mutationFn: (pkg: AdapterPackage) => capabilities.exportText(JSON.stringify(pkg, null, 2),
    `${pkg.id}-${pkg.version}-${item.digest.slice(0, 8)}.json`, t('adapter.export')) });
  const removal = useConfirmation();
  if (selected) return <ServiceForm service={selected} initialDigest={item.digest} onClose={() => setEditing(undefined)} />;
  if (removal.opened) return removal.dialog;
  return <FormModal opened title={item.name} onClose={onClose} submitting={download.isPending}>
    <Stack style={{ overflowWrap: 'anywhere' }}>
      <div><Text size="sm">{item.id} · {item.version}</Text>
        <CopyValue value={item.digest} label={t('adapter.digest', { digest: item.digest.slice(0, 12) })} /></div>
      {item.services.length > 0 && <Text size="sm">{t('adapter.inUse', { services: item.services.join(t('common.separator')) })}</Text>}
      {candidates?.map((service) => <Group key={service.id} gap="xs" wrap="nowrap">
        <div className="row-content"><Text fw={500} size="sm">{service.name}</Text>
          <Text c="dimmed" size="xs">{t('adapter.available')}</Text></div>
        <Button variant="light" onClick={() => setEditing(service.id)}>{t('adapter.reviewChanges')}</Button>
      </Group>)}
      {alternatives.length > 0 && <ErrorNotice error={services.error} />}
      {contents.isPending && <LoadingRows />}
      {contents.data && <PackageContents pkg={contents.data} />}
      <ErrorNotice error={contents.error ?? download.error} />
      <Group justify="space-between">
        {!item.builtin && !item.services.length && <Button variant="subtle" color="red" disabled={download.isPending}
          onClick={() => removal.confirm({ title: t('adapter.remove', { name: item.name, version: adapterVersion(item) }), label: t('common.remove'),
            action: async () => { await read(api.DELETE('/api/v1/adapters/{digest}', { params })); onClose(); },
          })}>{t('common.remove')}</Button>}
        <Button variant="light" ml="auto" disabled={!contents.data} loading={download.isPending}
          onClick={() => contents.data && download.mutate(contents.data)}>{window.locallHost?.shareText ? t('adapter.share') : t('adapter.export')}</Button>
      </Group>
    </Stack>
  </FormModal>;
}

export function AdapterSettings() {
  const { t } = useTranslation();
  const adapters = useQuery(adaptersQuery);
  const [selected, setSelected] = useState<string>();
  const items = adapters.data ?? [];
  const detail = items.find((item) => item.digest === selected);
  const close = () => setSelected(undefined);
  return <Stack gap="sm">
    <Group justify="space-between" gap="xs">
      <Title order={2}>{t('adapter.title')}</Title>
      <Button variant="light" leftSection={<IconFileImport size={16} />}
        onClick={() => setSelected('import')}>{t('adapter.import')}</Button>
    </Group>
    {adapters.isPending && <LoadingRows />}
    <ErrorNotice error={adapters.error} />
    {adapters.error && <Button variant="default" loading={adapters.isFetching}
      onClick={() => void adapters.refetch()}>{t('common.reload')}</Button>}
    {adapters.data && !items.length && <Text c="dimmed" size="sm">{t('adapter.noTemplates')}</Text>}
    {items.map((item) => <UnstyledButton key={item.digest} className="settings-adapter"
      aria-label={t('adapter.details', { name: item.name, version: adapterVersion(item) })} onClick={() => setSelected(item.digest)}>
      <span className="row-content">
        <Text span fw={500} size="sm">{item.name}</Text>
        <Text span size="xs" c="dimmed">{[adapterVersion(item), ...item.services].join(' · ')}</Text>
      </span>
      <IconChevronRight size={17} aria-hidden />
    </UnstyledButton>)}
    {selected === 'import' && <ImportAdapter installed={items} onClose={close} onInstalled={setSelected} />}
    {detail && <InstalledDetails item={detail} installed={items} onClose={close} />}
  </Stack>;
}
