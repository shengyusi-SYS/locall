import { Alert, Button, CopyButton, Group, Stack, Text } from '@mantine/core';
import { useMutation } from '@tanstack/react-query';
import { IconShare } from '@tabler/icons-react';
import { QRCodeSVG } from 'qrcode.react';
import { useTranslation } from 'react-i18next';
import { capabilities } from '../capabilities';

export function InviteCode({ invitation, description, lan, service }: {
  invitation: string; description: string; lan: boolean; service?: string;
}) {
  const { t } = useTranslation();
  const share = useMutation({ mutationFn: capabilities.share });
  const text = service ? t('sharing.message', { service, invitation }) : invitation;
  return <>
    <Stack gap="xs" align="center">
      <div className="qr-wrap">
        <QRCodeSVG value={invitation} size={220} marginSize={4} title={service ? t('sharing.qr') : t('pair.qr')} />
      </div>
      {lan && <Text size="sm" c="dimmed" ta="center">{t('pair.localOnly')}</Text>}
      <Text size="sm" c="dimmed" ta="center">{description}</Text>
    </Stack>
    <Group grow gap="sm">
      {capabilities.canShare && <Button px="xs" leftSection={<IconShare size={16} />} loading={share.isPending}
        onClick={() => share.mutate(text)}>{service ? t('sharing.send') : t('pair.share')}</Button>}
      <CopyButton value={invitation}>{({ copied, copy }) => <Button variant={capabilities.canShare ? 'default' : 'filled'}
        onClick={copy}>{copied ? t('common.copied') : t('pair.copy')}</Button>}</CopyButton>
    </Group>
    {share.error && <Alert color="red">{t('pair.shareFailed')}</Alert>}
  </>;
}
