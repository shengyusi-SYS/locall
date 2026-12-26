import type { FirstPacket } from './locall';

// OSC messages and bundles use four-byte alignment. Inspect only the header.
const accept: FirstPacket = (packet, channel) => {
  if (channel !== 'osc' || packet.length < 8 || packet.length % 4 !== 0) return false;
  if (packet[0] === 0x23) {
    return packet.length >= 16 && String.fromCharCode(...packet.subarray(0, 8)) === '#bundle\0';
  }
  if (packet[0] !== 0x2f) return false;
  const end = packet.indexOf(0);
  const tags = (end + 4) & ~3;
  return end > 1 && packet[tags] === 0x2c;
};

export default accept;
