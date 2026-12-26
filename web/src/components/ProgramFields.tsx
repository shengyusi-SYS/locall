import { useTranslation } from 'react-i18next';
import { useMemo, useState } from 'react';
import { ActionIcon, Button, Collapse, Combobox, Group, Stack, TagsInput, Text, TextInput, useCombobox } from '@mantine/core';
import type { UseFormReturnType } from '@mantine/form';
import { IconChevronDown, IconRefresh, IconSearch } from '@tabler/icons-react';
import { useQuery } from '@tanstack/react-query';
import { api, read } from '../api/client';
import type { NodeView, ProvidedService } from '../api/types';
import { filterPrograms, isSharedRuntime, matchesProgram, matchingPorts, programOptions, sameSelector, type ProgramOption } from '../programSelection';
import { parseServiceInput, type ServiceDraft, type ServiceTarget } from '../serviceDraft';
import { ServiceIcon } from './shared';
import classes from './ServiceForm.module.css';

export function ProgramFields({ form, target, service, programIcon, node, picking, setPicking }: {
  form: UseFormReturnType<ServiceDraft>;
  target: ServiceTarget;
  service?: ProvidedService;
  programIcon?: string;
  node?: NodeView;
  picking: boolean;
  setPicking: (value: boolean) => void;
}) {
  const { t } = useTranslation();
  const [advanced, setAdvanced] = useState(false);
  const store = useCombobox({ onDropdownClose: () => store.resetSelectedOption() });
  const [input, setInput] = useState('');
  const programs = useQuery({
    queryKey: ['programs'], queryFn: () => read(api.GET('/api/v1/programs')),
    enabled: Boolean(node?.program_rules),
    staleTime: 3000, refetchOnMount: 'always',
  });
  const discovered = programs.data ?? [];
  const options = useMemo(() => programOptions(programs.data ?? []), [programs.data]);
  const { program } = target;
  const selectProgram = (option?: ProgramOption) => {
    const parsed = parseServiceInput(input);
    const selector = option?.selector;
    const same = selector && sameSelector(selector, program);
    form.setValues({
      executable: selector?.executable ?? (parsed ? '' : input.trim()),
      directory: selector?.directory ?? '',
      arguments: selector?.arguments ?? [],
      programWebUrl: parsed?.web_url || (same ? form.values.programWebUrl : ''),
    });
    form.clearErrors();
    setPicking(false);
    setAdvanced(!option);
    if (!option) requestAnimationFrame(() => form.getInputNode('executable')?.focus());
  };

  if (!picking) {
    const selected = options.find((option) => sameSelector(option.selector, program));
    const icon = isSharedRuntime(program.executable) ? undefined : options.find((item) => item.selector.executable === program.executable)?.icon ??
      (program.executable === service?.program?.executable ? programIcon : undefined);
    const projects = new Set(discovered.filter((item) => matchesProgram(item, program)).map((item) => item.directory).filter(Boolean));
    const args = discovered.filter((item) => matchesProgram(item, { ...program, arguments: [] })).flatMap((item) => item.arguments);
    const ports = service?.program && sameSelector(service.program, program) && node?.runtime === 'running'
      ? service.endpoints.filter((item) => item.state === 'ready').map((item) => item.target.split(':').at(-1))
      : matchingPorts(discovered, program);
    const status = ports.length ? t('form.listening', { ports: ports.join(t('common.separator')) }) : programs.isLoading ? t('form.reading')
      : programs.isError ? t('form.readFailed') : t('service.waiting');
    const expanded = advanced || Boolean(form.errors.executable || form.errors.programWebUrl);
    return <Stack gap="xs">
      <Group className={classes.program} wrap="nowrap" gap="sm">
        <ServiceIcon program src={icon} />
        <div className="row-content">
          <Text size="sm" fw={600}>{selected?.name || target.defaultName || t('form.manual')}</Text>
          <Text size="xs" c="dimmed">{t('form.follow', { status })}</Text>
          {projects.size > 1 && <Text size="xs" c="orange">{t('form.multiple')}</Text>}
          {form.values.programWebUrl && <Text size="xs" c="dimmed" className="mono">{form.values.programWebUrl}</Text>}
        </div>
        <Button variant="subtle" size="compact-sm" onClick={() => {
          setInput('');
          setPicking(true);
        }}>{t('common.change')}</Button>
      </Group>
      <Button className={classes.programOptions} variant="subtle" size="compact-sm" onClick={() => setAdvanced(!expanded)} aria-expanded={expanded}
        rightSection={<IconChevronDown size={14} />}>{t('form.programOptions')}</Button>
      <Collapse expanded={expanded}><Stack gap="sm">
        <TextInput label={t('form.path')} autoComplete="off" autoCapitalize="off" spellCheck={false} {...form.getInputProps('executable')} />
        <TextInput label={t('form.directory')} autoComplete="off" autoCapitalize="off" spellCheck={false} {...form.getInputProps('directory')} />
        <TagsInput label={t('form.arguments')} placeholder={t('form.argumentHint')} splitChars={[]}
          data={[...new Set(args)].filter(Boolean)} isDuplicate={(value, current) => current.includes(value)} {...form.getInputProps('arguments')} />
        <TextInput label={t('form.webUrl')} placeholder="http://localhost:5173" autoComplete="off" autoCapitalize="off" spellCheck={false}
          {...form.getInputProps('programWebUrl')} />
      </Stack></Collapse>
    </Stack>;
  }

  const matches = filterPrograms(options, input, parseServiceInput(input)?.port);
  const counts = new Map<string, number>();
  for (const option of options) counts.set(option.name, (counts.get(option.name) ?? 0) + 1);
  return <Stack gap="xs">
    <Combobox store={store} onOptionSubmit={(selection) => {
      store.closeDropdown();
      selectProgram(matches.find((item) => item.id === selection));
    }}>
      <Group wrap="nowrap" gap={8}>
        <Combobox.EventsTarget withExpandedAttribute>
          <TextInput className="row-content" aria-label={t('target.searchProgram')} placeholder={t('form.programSearch')}
            autoCapitalize="off" spellCheck={false} value={input}
            leftSection={<IconSearch size={17} />} leftSectionPointerEvents="none"
            onFocus={() => store.openDropdown()} onClick={() => store.openDropdown()} onBlur={() => store.closeDropdown()}
            onChange={(event) => {
              setInput(event.currentTarget.value);
              store.resetSelectedOption();
              store.openDropdown();
            }} />
        </Combobox.EventsTarget>
        <ActionIcon variant="subtle" loading={programs.isFetching} aria-label={t('target.refresh')}
          onClick={() => void programs.refetch()}><IconRefresh size={18} /></ActionIcon>
      </Group>
      <Combobox.Options className={classes.options} aria-label={t('target.choose')}>
        {matches.map(({ id, icon, name, selector, ports, context, runtime }) => {
          const detail = (counts.get(name) ?? 0) > 1
            ? [selector.directory || selector.executable, context].filter(Boolean).join(' · ') : '';
          return <Combobox.Option key={id} value={id} className={classes.option}>
            <ServiceIcon program src={icon} />
            <div className="row-content">
              <Text size="sm" fw={600}>{name}</Text>
              <Text size="xs" c="dimmed">{[runtime !== name && runtime,
                ports.length && t('form.listening', { ports: ports.join(t('common.separator')) })].filter(Boolean).join(' · ')}</Text>
              {detail && <Text size="xs" className="mono" c="dimmed">{detail}</Text>}
            </div>
          </Combobox.Option>;
        })}
        {!matches.length && <Combobox.Empty>
          {programs.isLoading ? t('target.looking') : programs.isError ? t('target.failed') : t('target.none')}
        </Combobox.Empty>}
      </Combobox.Options>
    </Combobox>
    <Group gap={8} justify="space-between">
      <Button variant="subtle" size="compact-sm" onClick={() => selectProgram()}>{t('form.manual')}</Button>
      {program.executable && <Button variant="subtle" size="compact-sm" onClick={() => setPicking(false)}>{t('form.keepProgram')}</Button>}
    </Group>
  </Stack>;
}
