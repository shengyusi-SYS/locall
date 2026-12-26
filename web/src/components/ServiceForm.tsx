import { useTranslation } from 'react-i18next';
import { useId, useRef, useState } from 'react';
import {
  Button, Group, SegmentedControl, Select, Stack, Text, TextInput,
} from '@mantine/core';
import type { UseFormReturnType } from '@mantine/form';
import { IconChevronDown } from '@tabler/icons-react';
import { useLocalizedForm } from '../useLocalizedForm';
import { useDebouncedValue } from '@mantine/hooks';
import { useQuery, useQueryClient } from '@tanstack/react-query';
import { api, read } from '../api/client';
import { nodeQuery, servicesQuery } from '../api/queries';
import type { ProvidedService } from '../api/types';
import { deviceLabels } from '../deviceNames';
import { parseServiceInput, serviceDraft, serviceTarget, type ServiceDraft, type ServiceTarget } from '../serviceDraft';
import { modeLabel } from '../servicePresentation';
import { createService } from '../shareService';
import { ServiceShareDialog } from './ServiceControls';
import { useApplicationTemplate } from './ApplicationTemplate';
import { ProgramFields } from './ProgramFields';
import { ServiceEndpoints } from './ServiceEndpoints';
import { ErrorNotice, FormActions, FormModal, useCommand } from './shared';
import classes from './ServiceForm.module.css';

type Source = ServiceDraft['kind'] | 'application' | 'existing';

interface ServiceFormProps {
  service?: ProvidedService;
  initialDigest?: string;
  programIcon?: string;
  peerId?: string;
  onClose: () => void;
  onCreated?: (destination: string) => void;
}

function useRulePreview(service: ProvidedService | undefined, { rule, expected_rule_revision }: ServiceTarget['update'], enabled: boolean) {
  const key = enabled ? JSON.stringify(rule) : undefined;
  const [settled] = useDebouncedValue(key, 200);
  const ready = !!key && key === settled;
  return useQuery({
    queryKey: ['service-preview', service?.id, expected_rule_revision, ready ? key : null, service?.shared_with],
    enabled: ready, retry: false, staleTime: 'static', gcTime: 0,
    queryFn: ({ signal }) => read(api.POST('/api/v1/services/{service_id}/preview', {
      params: { path: { service_id: service!.id } }, body: { rule, expected_rule_revision }, signal,
    })),
  });
}

function LinkSettings({ form }: { form: UseFormReturnType<ServiceDraft> }) {
  const { t } = useTranslation();
  const { linkMode, parallel } = form.values;
  const summary = linkMode !== 'relay' && parallel === 1
    ? `${modeLabel(linkMode)} · ${t('form.onePort')}` : modeLabel(linkMode, parallel);
  return <details className={classes.limits}>
    <summary>
      <span>{t('form.limits')}</span>
      <Text span size="xs" c="dimmed">{summary}</Text>
      <IconChevronDown size={16} aria-hidden />
    </summary>
    <div className={classes.linkSettings}>
      <Select label={t('form.allowedPaths')} allowDeselect={false}
        data={(['auto', 'udp', 'tcp', 'relay'] as const).map((value) => ({ value, label: modeLabel(value) }))}
        {...form.getInputProps('linkMode')} />
      {linkMode !== 'relay' && <Stack gap={8}>
        <Text size="sm" fw={500}>{t('form.parallel')}</Text>
        <SegmentedControl<ServiceDraft['parallel']> fullWidth aria-label={t('form.parallel')}
          value={parallel} onChange={(value) => form.setFieldValue('parallel', value)}
          data={[{ value: 1, label: t('form.onePort') }, { value: 2, label: t('form.twoPorts') }, { value: 4, label: t('form.fourPorts') }]} />
      </Stack>}
    </div>
  </details>;
}

export default function ServiceForm({ service, initialDigest, programIcon, peerId, onClose, onCreated }: ServiceFormProps) {
  const { t } = useTranslation();
  const client = useQueryClient();
  const { data: node } = useQuery(nodeQuery);
  const services = useQuery({ ...servicesQuery, enabled: !service });
  const confirmRevoke = useRef<HTMLButtonElement>(null);
  const revokeNotice = useId();
  const [picking, setPicking] = useState(false);
  const [selection, setSelection] = useState<'application' | 'existing' | undefined>(
    service?.adapter || initialDigest ? 'application' : undefined);
  const [serviceId, setServiceId] = useState<string | null>(null);
  const [sharing, setSharing] = useState<string>();
  const [{ original, initialValues }] = useState(() => ({ original: service, initialValues: serviceDraft(service) }));
  const form = useLocalizedForm<ServiceDraft>({
    initialValues,
    onValuesChange: () => { if (mutation.isError) mutation.reset(); },
    validate: {
      endpoints: { address: (value, values, path) => {
        if (values.kind === 'program' || (values.kind === 'port' && path !== 'endpoints.0.address')) return null;
        return parseServiceInput(value) ? null : t('form.validTarget');
      } },
      executable: (value, values) => values.kind === 'program' && !value.trim() ? t('form.validProgram') : null,
      programWebUrl: (value, values) => values.kind === 'program' && value.trim() && !parseServiceInput(value)?.web_url
        ? t('form.validUrl') : null,
    },
  });

  const source = selection ?? form.values.kind;
  const existing = source === 'existing';
  const application = source === 'application';
  const template = useApplicationTemplate(application, original, node?.program_rules, initialDigest);
  const manual = source === 'service' || source === 'port';
  const detect = manual && !!node?.program_rules && form.values.endpoints.some((item) =>
    !item.id || item.address !== initialValues.endpoints.find((saved) => saved.id === item.id)?.address);
  const ports = useQuery({
    queryKey: ['listening-ports'], queryFn: () => read(api.GET('/api/v1/listening-ports')),
    enabled: detect, refetchOnWindowFocus: false, retry: false, gcTime: 0,
  });
  const target = serviceTarget(form.values, original, template.selection, ports.data);
  const { update } = target;
  const conflict = update.rule && update.expected_rule_revision !== service?.rule_revision;
  const available = (services.data ?? []).filter((item) => !peerId || item.id === serviceId || !item.shared_with.some((grant) => grant.peer_id === peerId));
  const current = existing ? available.find((item) => item.id === serviceId) : undefined;
  const choosing = existing ? !current : application ? !template.hasInstance : source === 'program' && picking;
  const incomplete = application ? !template.selection : source === 'program' ? picking
    : manual && ((detect && ports.isFetching) || target.endpoints.some((item) => !item.protocol));
  const review = Boolean(service && update.rule && !conflict && !incomplete && (application || form.isValid()));
  const preview = useRulePreview(service, update, review);
  const impact = preview.data;
  const disabled = service ? incomplete || conflict || !Object.keys(update).length || (review && (!impact || preview.isFetching || preview.isError))
    : existing ? !current : incomplete;

  const mutation = useCommand(async () => {
    if (original) {
      await read(api.PATCH('/api/v1/services/{service_id}', {
        params: { path: { service_id: original.id } },
        body: { ...update, expected_revocations: impact?.affected.map((item) => item.peer_id) },
      }));
      onClose();
      return;
    }
    if (current) return setSharing(current.id);
    const saved = await createService(client, {
      name: form.values.name.trim() || target.defaultName || t('form.local'),
      rule: target.rule, link_mode: form.values.linkMode,
      parallel: form.values.linkMode === 'relay' ? 1 : form.values.parallel,
    });
    setSharing(saved.id);
  });

  if (sharing) return <ServiceShareDialog serviceId={sharing} peerId={peerId} onClose={() => {
    if (!onCreated) return onClose();
    const focus = new URLSearchParams({ service: sharing });
    if (peerId) focus.set('peer', peerId);
    onCreated(`/?${focus}`);
  }} />;

  const affected = deviceLabels(impact?.affected ?? []).map((item) => item.label);
  const removed = impact?.removes_endpoints && !impact.replaces_target && !!service?.shared_with.length;
  const disconnects = service && !conflict && !impact?.replaces_target && (update.link_mode || update.parallel)
    && node?.service_connections.some((item) => item.direction === 'incoming' && item.service_id === service.id && item.active_flows > 0);
  const sources: { value: Source; label: string }[] = [
    { value: 'service', label: t('common.service') },
    ...(node?.program_rules ? [{ value: 'program' as const, label: t('target.program') }] : []),
    { value: 'port', label: t('form.fixed') },
    { value: 'application', label: t('form.templateTab') },
    ...(available.length || existing ? [{ value: 'existing' as const, label: t('form.existing') }] : []),
  ];
  const label = service
    ? affected.length ? t('form.changeTarget') : template.updating ? t('form.adopt') : t('common.save')
    : existing ? t('common.continue') : t('sharing.createContinue');
  const submit = () => { if (!disabled && !mutation.isPending) mutation.mutate(undefined); };
  const focusError = (errors: typeof form.errors) => {
    const first = Object.keys(errors)[0];
    if (first) requestAnimationFrame(() => form.getInputNode(first)?.focus());
  };
  return <FormModal title={service ? t('service.edit') : t('service.share')} expanded opened onClose={onClose} submitting={mutation.isPending}>
    <form className={classes.form} inert={mutation.isPending} onSubmit={(event) => {
      if (affected.length) {
        event.preventDefault();
        confirmRevoke.current?.focus();
      } else if (existing || application) {
        event.preventDefault();
        submit();
      } else form.onSubmit(submit, focusError)(event);
    }}>
      {/* Implicit submissions from text fields should focus the destructive action, never activate it. */}
      {affected.length > 0 && <button type="submit" hidden />}
      <Stack>
        {!service && <SegmentedControl<Source> className={classes.source} data-count={sources.length}
          data={sources} fullWidth aria-label={t('form.select')} value={source}
          onChange={(value) => {
            if (value === 'application' || value === 'existing') setSelection(value);
            else {
              setSelection(undefined);
              form.setFieldValue('kind', value);
            }
            setPicking(value === 'program' && !form.values.executable);
            form.clearErrors();
            mutation.reset();
          }} />}
        {!service && <ErrorNotice error={services.error} />}
        {existing ? <>
          <Select label={t('common.service')} placeholder={t('form.pick')}
            value={current?.id ?? null} onChange={setServiceId} searchable={available.length > 6}
            data={available.map((item) => ({
              value: item.id, label: [item.name, item.adapter ? t('service.channels', { count: item.endpoints.length }) : item.endpoints.map((endpoint) =>
                `${endpoint.protocol === 'udp' ? 'UDP ' : ''}${endpoint.target.split(':').at(-1)}`).join(t('common.separator'))].filter(Boolean).join(' · '),
            }))}
            nothingFoundMessage={t('form.noServices')} />
          {current && <Stack gap={4}>
            {current.program && <Text size="xs" className="mono">{current.program.executable}</Text>}
            <Text size="sm" c="dimmed">{current.adapter ? t('form.basePort', { port: current.adapter.base_port })
              : current.endpoints.map((item) => item.web_url || `${item.protocol.toUpperCase()} ${item.target}`).join(t('common.separator')) || t('service.waiting')}</Text>
          </Stack>}
        </> : <>
          {application ? template.fields : source === 'program'
            ? <ProgramFields form={form} target={target} service={service} programIcon={programIcon} node={node} picking={picking} setPicking={setPicking} />
            : <ServiceEndpoints form={form} target={target} editing={!!service} detecting={detect && ports.isFetching} />}
          {!choosing && <TextInput label={service ? t('form.name') : t('form.nameOptional')}
            placeholder={service?.name || target.defaultName || t('form.autoName')} {...form.getInputProps('name')} />}
        </>}
        {!choosing && !existing && <LinkSettings form={form} />}
        {disconnects && <Text size="sm" c="orange" role="status">{t(update.link_mode ? 'form.linkWarning' : 'form.parallelWarning')}</Text>}
        {affected.length > 0 && <Text id={revokeNotice} size="sm" c="orange" role="alert">{t('form.revoke', { devices: affected.join(t('common.separator')) })}</Text>}
        {removed && <Text size="sm" c="orange" role="alert">{t('form.removeWarning')}</Text>}
        {conflict && <Text size="sm" c="red" role="alert">{t('form.stale')}</Text>}
        {!conflict && <ErrorNotice error={preview.error ?? mutation.error} />}
        {affected.length ? <Group className="form-actions" justify="flex-end">
          <Button variant="subtle" color="gray" disabled={mutation.isPending} onClick={onClose}>{t('common.cancel')}</Button>
          <Button ref={confirmRevoke} type="button" color="red" aria-describedby={revokeNotice} loading={mutation.isPending}
            disabled={disabled} onKeyDown={(event) => { if (event.repeat && event.key === 'Enter') event.preventDefault(); }}
            onClick={submit}>{label}</Button>
        </Group> : <FormActions loading={mutation.isPending} label={label} disabled={disabled}
          danger={Boolean(removed)} onCancel={onClose} />}
      </Stack>
    </form>
  </FormModal>;
}
