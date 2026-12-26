import { useTranslation } from 'react-i18next';
import { useEffect, useEffectEvent, useRef, useState } from 'react';
import { Alert, AspectRatio, Button, Group, LoadingOverlay, Stack, Text } from '@mantine/core';
import type QrScanner from 'qr-scanner';
import { FormModal } from './shared';

export function QrCameraDialog({ onRead, onClose }: { onRead: (text: string) => void; onClose: () => void }) {
  const { t } = useTranslation();
  const video = useRef<HTMLVideoElement>(null);
  const [error, setError] = useState(false);
  const [starting, setStarting] = useState(true);
  const [attempt, setAttempt] = useState(0);
  const received = useEffectEvent(onRead);

  useEffect(() => {
    let disposed = false;
    let finished = false;
    let scanner: QrScanner | undefined;
    setError(false);
    setStarting(true);
    const start = async () => {
      try {
        const { default: Scanner } = await import('qr-scanner');
        if (disposed || !video.current) return;
        scanner = new Scanner(video.current, ({ data }) => {
          if (disposed || finished) return;
          finished = true;
          scanner?.stop();
          received(data);
        }, { returnDetailedScanResult: true, onDecodeError: () => undefined });
        await scanner.start();
        if (!disposed) setStarting(false);
      } catch {
        scanner?.destroy();
        if (!disposed) { setError(true); setStarting(false); }
      }
    };
    void start();
    return () => { disposed = true; scanner?.destroy(); };
  }, [attempt]);

  return <FormModal title={t('pair.scan')} opened onClose={onClose}>
    <Stack>
      <Text size="sm" c="dimmed">{t('camera.hint')}</Text>
      <AspectRatio ratio={4 / 3} bg="var(--surface-muted)" bdrs="md" style={{ overflow: 'hidden' }}>
        <video ref={video} autoPlay muted playsInline aria-label={t('camera.preview')} style={{ objectFit: 'cover' }} />
        <LoadingOverlay visible={starting} loaderProps={{ size: 'sm', 'aria-label': t('camera.starting') }} />
      </AspectRatio>
      {error && <Alert color="red" role="alert">{t('camera.failed')}</Alert>}
      <Group justify="flex-end">
        <Button variant="default" onClick={onClose}>{t('common.cancel')}</Button>
        {error && <Button onClick={() => setAttempt((value) => value + 1)}>{t('common.retry')}</Button>}
      </Group>
    </Stack>
  </FormModal>;
}
