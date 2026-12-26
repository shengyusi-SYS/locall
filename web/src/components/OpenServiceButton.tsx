import { useTranslation } from 'react-i18next';
import { useContext } from 'react';
import { Button, CopyButton } from '@mantine/core';
import { notifications } from '@mantine/notifications';
import { useMutation } from '@tanstack/react-query';
import { IconCheck, IconCopy, IconExternalLink } from '@tabler/icons-react';
import { capabilities } from '../capabilities';
import type { Entry } from '../api/types';
import { entryAddress } from '../servicePresentation';
import { LocalManagement } from '../session';

export function EntryAccessButton({ entry, primary }: { entry: Entry; primary?: boolean }) {
  const url = entry.web_url;
  const variant = primary ? 'filled' : 'light';
  const { t } = useTranslation();
  const local = useContext(LocalManagement);
  const open = useMutation({
    mutationFn: (address: string) => capabilities.openUrl(address),
    onError: () => notifications.show({ color: 'red', message: t('service.openFailed') }),
  });
  const canOpen = local && url;
  return <>
    {canOpen && <Button component="a" href={url} target="_blank" rel="noopener noreferrer"
      variant={variant} loading={open.isPending} leftSection={<IconExternalLink size={16} />}
      onClick={(event) => { if (window.locallHost?.openUrl) { event.preventDefault(); open.mutate(url); } }}>{t('common.open')}</Button>}
    {(!canOpen || primary) && <CopyButton value={entryAddress(entry)}>{({ copied, copy }) =>
      <Button variant={canOpen ? 'default' : variant} onClick={copy} aria-label={copied ? t('common.copied') : t('entry.copy')}
        leftSection={copied ? <IconCheck size={16} /> : <IconCopy size={16} />}>{copied ? t('common.copied') : entry.adapter_id === 'sunshine' ? t('entry.copyHost') : t('common.copy')}</Button>
    }</CopyButton>}
  </>;
}
