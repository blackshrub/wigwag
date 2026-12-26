INSERT INTO users (id, name, token, webhook, jid, device_jid, events, history, hmac_key, proxy_url) VALUES
  ('0a1b', 'shop', 'a-made-up-token', 'https://example.com/hook', '6281100001001:7@s.whatsapp.net',
   '6281100001001:7@s.whatsapp.net', 'Message,ReadReceipt,Presence', 100, X'00', ''),
  ('2c3d', 'office', 'another-token', '', '6281100001002@s.whatsapp.net', '', '', 0, NULL, 'http://proxy.example.com:3128');
INSERT INTO message_history
  (user_id, chat_jid, sender_jid, message_id, timestamp, message_type, text_content, quoted_message_id, datajson) VALUES
  ('0a1b', '6281100001002@s.whatsapp.net', '6281100001002:4@s.whatsapp.net', 'W1', '2026-12-20 08:10:00 +0000 UTC', 'text', 'Are you open?', '', '{}'),
  ('0a1b', '6281100001002@s.whatsapp.net', '6281100001002:4@s.whatsapp.net', 'W2', '2026-12-20 08:11:00 +0000 UTC', 'edit', 'Are you open at nine?', 'W1', '{}'),
  ('0a1b', '6281100001002@s.whatsapp.net', 'me', 'W3', '2026-12-20 08:12:00 +0000 UTC', 'text', 'Yes, come in.', '', ''),
  ('0a1b', '6281100001002@s.whatsapp.net', '6281100001002:4@s.whatsapp.net', 'W4', '2026-12-20 08:13:00 +0000 UTC', 'image', 'The way to our door', '',
   '{"Info":{"IsFromMe":false},"Message":{"imageMessage":{"URL":"https://mmg.whatsapp.net/made-up","directPath":"/made-up","mediaKey":"AQID","fileSHA256":"BAUG","fileEncSHA256":"BwgJ","fileLength":1234}}}'),
  ('0a1b', '120363000000001001@g.us', '100000000001002:4@lid', 'W5', '2026-12-20 08:14:00 +0000 UTC', 'text', 'Good morning', '', '{}'),
  ('0a1b', '120363000000001001@g.us', '100000000001002:4@lid', 'W6', '2026-12-20 08:15:00 +0000 UTC', 'text', 'Wrong group', '', '{}'),
  ('0a1b', '120363000000001001@g.us', '100000000001002:4@lid', 'W7', '2026-12-20 08:16:00 +0000 UTC', 'delete', 'W6', '', '{}'),
  ('0a1b', '6281100001002@s.whatsapp.net', 'me', 'W8', '2026-12-20 08:17:00 +0000 UTC', 'contact', 'The baker', '', '{}');
