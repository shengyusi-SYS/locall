import { setLanguage } from '../src/i18n';
import { beforeAll, expect, test } from 'bun:test';
import { deviceNameError, deviceOptions } from '../src/deviceNames';

beforeAll(() => setLanguage('zh-CN'));

test('device names use Unicode characters, while a blank local alias restores the reported name', () => {
  expect(deviceNameError('  ')).toBe('请输入设备名称');
  expect(deviceNameError('  ', true)).toBeNull();
  expect(deviceNameError('😀'.repeat(64))).toBeNull();
  expect(deviceNameError('😀'.repeat(65))).not.toBeNull();
});

test('duplicate display names remain selectable by stable device identity', () => {
  const devices = ['abcdef123', 'ghijkl123', 'unique123'].map((peer_id, index) => ({
    peer_id, name: index === 2 ? '家里 NAS' : 'MacBook', reported_name: 'MacBook', alias: null, pairing_id: 'pair', paired_at: 0,
  }));
  const options = deviceOptions(devices);
  expect(options.map((option) => option.label)).toEqual(['MacBook · abcdef', 'MacBook · ghijkl', '家里 NAS']);
  expect(options.map((option) => option.value)).toEqual(devices.map((device) => device.peer_id));
});
