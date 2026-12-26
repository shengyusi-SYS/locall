-- Keep an enabled listener. A fixed UDP port alone never opted into TCP.
UPDATE metadata SET value = json_remove(
    json_set(value, '$.direct_port', coalesce(json_extract(value, '$.tcp.listen_port'), 0)),
    '$.udp_port', '$.tcp.listen_port'
) WHERE key = 'settings';

-- Stored values were canonical tcp://host:port or udp://host:port.
UPDATE devices SET fixed_addresses = (
    SELECT json_group_array(DISTINCT replace(substr(value, 7), ':13132', ''))
    FROM json_each(fixed_addresses)
) WHERE fixed_addresses <> '[]';

UPDATE pairings SET route = json_remove(json_set(route, '$.fixed',
    replace(substr(json_extract(route, '$.tcp'), 7), ':13132', '')), '$.tcp')
WHERE json_extract(route, '$.tcp') IS NOT NULL;
