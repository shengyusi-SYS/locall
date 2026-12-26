import type { LinkHistory, LinkSample, LocalEgress } from './api/types';
import { controlRequestError } from './deviceNames';
import { t } from './i18n';
import { connectionPathLabel, egressFallback, interfaceLabel } from './servicePresentation';

function sameEgress(a?: LocalEgress | null, b?: LocalEgress | null) {
  if (!a?.interface_id) return !b?.interface_id;
  return a.interface_id === b?.interface_id && a.kind === b?.kind;
}

function sameRoute(a: LinkSample, b: LinkSample) {
  return a.path_id === b.path_id && a.route?.path === b.route?.path
    && a.route?.relay_host === b.route?.relay_host && a.route?.ip_version === b.route?.ip_version
    && sameEgress(a.local_egress, b.local_egress);
}

type Point = { at: number; rtt: number | null; sent: number | null; received: number | null };
type LinkEvent = { sample: LinkSample; previous?: LinkSample; changed: boolean };

function routeName(sample?: LinkSample) {
  if (!sample?.route) return '';
  const { path, ip_version, relay_host } = sample.route;
  const name = connectionPathLabel(path) + (sample.path_id != null ? ' #' + sample.path_id : '');
  return [name, ip_version && 'IPv' + ip_version, relay_host, interfaceLabel(sample.local_egress, true)].filter(Boolean).join(' · ');
}

export function eventText({ sample, previous }: LinkEvent) {
  const from = routeName(previous);
  const to = routeName(sample);
  const { ended, decision_reason, error_code } = sample;
  const end = ended === 'idle' ? t('monitor.released') : ended && t(`monitor.${ended}`);
  // The end reason belongs to the previous path, even if its replacement is already selected.
  const before = [from !== to && from, end].filter(Boolean).join(' · ');
  const transition = [before, to || (!end && t('monitor.noSelection'))].filter(Boolean).join(' → ');
  const reason = decision_reason && decision_reason !== 'direct' && decision_reason !== 'relay' && t(`monitor.${decision_reason}`);
  const error = controlRequestError(error_code) || (previous?.error_code && to && t('monitor.recovered'));
  return [transition, reason, egressFallback(sample.local_egress), error].filter(Boolean).join(' · ');
}

export function historyWindow(data: Pick<LinkHistory, 'now' | 'samples'>, minutes: number) {
  const start = data.now - minutes * 60_000;
  const samples = data.samples.filter((s) => s.at >= start && s.at <= data.now);
  const points: Point[] = [];
  const events: LinkEvent[] = [];
  const latencies: number[] = [];
  let sent = 0, lost = 0;
  for (const [i, sample] of samples.entries()) {
    const previous = samples[i - 1] as LinkSample | undefined;
    const gap = !!previous && sample.at - previous.at > 10_000;
    const changed = !!sample.ended || (!!previous && !gap && !sameRoute(sample, previous));
    const reset = previous?.route && sample.route && sample.sent_packets == null;
    if (previous && (gap || changed || reset)) {
      points.push({ at: (previous.at + sample.at) / 2, rtt: null, sent: null, received: null });
    }
    if (sample.route) latencies.push(sample.route.rtt_ms);
    // The first sample's delta may begin outside the selected time range.
    const continuous = previous?.route && sample.route && !gap && !changed && !reset;
    if (continuous && sample.sent_packets != null && sample.lost_packets != null) {
      sent += sample.sent_packets;
      lost += sample.lost_packets;
    }
    const rate = continuous ? sample.rate : null;
    points.push({ at: sample.at, rtt: sample.route?.rtt_ms ?? null,
      sent: rate?.sent_bytes_per_second ?? null, received: rate?.received_bytes_per_second ?? null });
    if (changed || gap || (previous ? (sample.error_code !== previous.error_code
        || sample.decision_reason !== previous.decision_reason
        || sample.local_egress?.fallback_reason !== previous.local_egress?.fallback_reason)
      : sample.error_code || !sample.route || sample.decision_reason === 'fallback')) {
      events.push({ sample, previous: gap ? undefined : previous, changed });
    }
  }
  latencies.sort((a, b) => a - b);
  const n = latencies.length;
  const median = n ? (latencies[Math.floor((n - 1) / 2)] + latencies[Math.floor(n / 2)]) / 2 : null;
  return { points, events: events.reverse(), start, median, count: n, p95: n ? latencies[Math.ceil(n * .95) - 1] : null,
    // Delayed loss declarations can refer to packets sent before this window.
    sent, lost, loss: sent && lost <= sent ? lost * 100 / sent : null };
}
