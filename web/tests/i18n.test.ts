import { expect, test } from 'bun:test';
import sharedEn from '../../locales/messages/en.json';
import sharedZh from '../../locales/messages/zh-CN.json';
import cliEn from '../../locales/cli/en.json';
import cliZh from '../../locales/cli/zh-CN.json';
import { channelName, messageText, setLanguage, t, tcpAdvice } from '../src/i18n';
import webEn from '../src/locales/en.json';
import webZh from '../src/locales/zh-CN.json';

function placeholders(catalog: Record<string, Record<string, string>>) {
  return Object.fromEntries(Object.entries(catalog).flatMap(([section, labels]) =>
    Object.entries(labels).map(([key, value]) => [
      section + '.' + key.replace(/_one$/, '_other'),
      [...new Set(value.match(/(?:%\{|\{\{)\w+\}\}?/g))].sort(),
    ])));
}

test('the CLI and dashboard translations keep their keys and arguments', () => {
  expect(placeholders(cliEn)).toEqual(placeholders(cliZh));
  expect(placeholders(webEn)).toEqual(placeholders(webZh));
  expect(placeholders({ monitor: sharedEn.monitor, tcpAdvice: sharedEn.tcpAdvice, stations: sharedEn.stations }))
    .toEqual(placeholders({ monitor: sharedZh.monitor, tcpAdvice: sharedZh.tcpAdvice, stations: sharedZh.stations }));
});

test('switching languages updates counts and known messages without translating user content', () => {
  const message = 'Services using this version: 我的 NAS, Game: 2';
  setLanguage('en');
  expect(t('catalog.ports', { count: 1 })).toBe('1 port');
  expect(t('catalog.ports', { count: 2 })).toBe('2 ports');
  expect(channelName('sunshine', '视频')).toBe('Video');
  expect(channelName('custom', '视频')).toBe('视频');
  expect(messageText(message)).toBe(message);
  expect(tcpAdvice('TCP_NO_ADDRESS')).toBe(sharedEn.tcpAdvice.TCP_NO_ADDRESS);
  expect(tcpAdvice('UNKNOWN')).toBeUndefined();
  setLanguage('zh-CN');
  expect(tcpAdvice('TCP_NO_ADDRESS')).toBe(sharedZh.tcpAdvice.TCP_NO_ADDRESS);
  expect(t('catalog.ports', { count: 2 })).toBe('2 个端口');
  expect(messageText(message)).toBe('仍在使用此版本的服务: 我的 NAS, Game: 2');
});
