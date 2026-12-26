/** Decide whether to start a UDP session. The bytes are a copy of the first packet. */
export type FirstPacket = (packet: Uint8Array, channel: string) => boolean;
