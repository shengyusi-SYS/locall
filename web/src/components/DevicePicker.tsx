import { useTranslation } from 'react-i18next';
import { useState } from 'react';
import { Button, Combobox, Text, TextInput, UnstyledButton, useCombobox } from '@mantine/core';
import { Link } from 'react-router-dom';
import { IconCheck, IconChevronDown, IconDeviceDesktop, IconLayoutList, IconScan, IconSearch } from '@tabler/icons-react';
import type { DeviceOption } from '../serviceCatalog';
import { controlStatus } from '../deviceNames';
import { ConnectionBadge } from './shared';
import classes from './DevicePicker.module.css';

type Props = {
  options: DeviceOption[]; current?: DeviceOption; running: boolean; onSelect: (peer?: string) => void;
};

function useDeviceSearch(options: DeviceOption[]) {
  const [search, setSearch] = useState('');
  const searchable = options.length > 6;
  const term = searchable && search.trim().toLowerCase();
  const matches = term ? options.filter(({ label, device }) =>
    [label, device.reported_name, device.peer_id].some((value) => value.toLowerCase().includes(term))) : options;
  return { search, setSearch, term, searchable, matches };
}

export function DeviceRail({ options, current, running, onSelect }: Props) {
  const { t } = useTranslation();
  const { search, setSearch, searchable, matches } = useDeviceSearch(options);
  const choose = (value?: string) => { setSearch(''); onSelect(value); };
  return <nav aria-label={t('common.device')} className={classes.rail}>
    {!!options.length && <UnstyledButton className={classes.item} aria-pressed={!current} onClick={() => choose()}>
      <IconLayoutList size={19} />{t('workspace.all')}</UnstyledButton>}
    {!!options.length && <Text size="xs" c="dimmed" px="sm" mt="md" mb={2}>{t('common.device')}</Text>}
    {searchable && <TextInput type="search" aria-label={t('device.search')} placeholder={t('device.search')} size="xs"
      leftSection={<IconSearch size={15} />} value={search} onChange={(event) => setSearch(event.currentTarget.value)}
      onKeyDown={(event) => { if (event.key === 'Escape') { setSearch(''); event.stopPropagation(); } }} />}
    {!matches.length && searchable && <Text size="sm" c="dimmed" px="sm">{t('form.noDevices')}</Text>}
    {matches.map(({ device, suffix, label, connection, value }) => {
      const status = t(controlStatus(connection).label);
      return <UnstyledButton key={value} className={classes.item} aria-pressed={current?.value === value}
        aria-label={label} aria-description={running ? status : undefined} onClick={() => choose(value)}>
        <IconDeviceDesktop size={18} />
        <Text span size="sm" fw={500} truncate className="row-content" title={label}>{device.name}</Text>
        {suffix && <Text span size="xs" c="dimmed" className="mono">{suffix}</Text>}
        {running && <span title={status} className={classes.indicator} data-state={connection?.state ?? 'disconnected'} />}
      </UnstyledButton>;
    })}
    <Button component={Link} to="/pair" variant="subtle" justify="start" mt={6} leftSection={<IconScan size={17} />}>{t('workspace.receive')}</Button>
  </nav>;
}

export function DevicePicker({ options, current, running, onSelect, single }: Props & { single?: boolean }) {
  const { t } = useTranslation();
  const label = current?.label ?? t(single ? 'common.device' : 'workspace.all');
  const { search, setSearch, term, searchable, matches } = useDeviceSearch(options);
  const store = useCombobox({
    onDropdownOpen: (source) => {
      store.updateSelectedOptionIndex('active', { scrollIntoView: true });
      if (searchable && source === 'keyboard') store.focusSearchInput();
    },
    onDropdownClose: (source) => {
      store.resetSelectedOption();
      setSearch('');
      if (source === 'keyboard') store.focusTarget();
    },
  });
  return <Combobox store={store} position="bottom-start" width="min(320px, calc(100vw - 24px))" onOptionSubmit={(value) => {
    store.closeDropdown();
    store.focusTarget();
    onSelect(value === 'all' ? undefined : value);
  }}>
    <Combobox.Target targetType="button" withExpandedAttribute>
      <UnstyledButton className={classes.trigger} data-single={single} aria-label={t('device.pick')} aria-description={label}
        onClick={() => store.toggleDropdown()}>
        <Text span fw={600} className="row-content" truncate>{label}</Text>
        <IconChevronDown size={16} />
      </UnstyledButton>
    </Combobox.Target>
    <Combobox.Dropdown>
      {searchable && <Combobox.Search aria-label={t('device.search')} placeholder={t('device.search')} leftSection={<IconSearch size={16} />}
        value={search} onChange={(event) => {
          setSearch(event.currentTarget.value);
          store.resetSelectedOption();
        }} />}
      <Combobox.Options aria-label={t('device.scope')} className={classes.list}>
        {!single && !term && <Combobox.Option value="all" active={!current} aria-selected={!current} className={classes.option}>
          <IconCheck size={16} visibility={current ? 'hidden' : 'visible'} />{t('workspace.all')}</Combobox.Option>}
        {matches.map(({ value, label, connection }) => {
          const selected = value === current?.value;
          return <Combobox.Option key={value} value={value} active={selected}
            aria-selected={selected} className={classes.option}>
            <IconCheck size={16} visibility={selected ? 'visible' : 'hidden'} />
            <Text span size="sm" className="row-content">{label}</Text>
            {running && <ConnectionBadge connection={connection} />}
          </Combobox.Option>;
        })}
        {!!term && !matches.length && <Combobox.Empty>{t('form.noDevices')}</Combobox.Empty>}
      </Combobox.Options>
      <Button component={Link} to="/pair" variant="subtle" fullWidth leftSection={<IconScan size={16} />}>{t('workspace.receive')}</Button>
    </Combobox.Dropdown>
  </Combobox>;
}
