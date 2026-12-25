PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE schema_info (
			version INTEGER PRIMARY KEY,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
		);
INSERT INTO schema_info VALUES(1,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(2,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(3,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(4,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(5,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(6,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(7,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(8,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(9,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(10,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(11,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(12,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(13,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(14,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(15,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(16,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(17,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(18,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(19,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(20,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(21,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(22,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(23,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(24,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(25,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(26,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(27,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(28,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(29,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(30,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(31,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(32,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(33,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(34,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(35,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(36,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(37,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(38,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(39,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(40,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(41,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(42,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(43,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(44,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(45,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(46,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(47,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(48,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(49,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(50,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(51,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(52,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(53,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(54,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(55,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(56,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(57,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(58,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(59,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(60,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(61,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(62,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(63,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(64,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(65,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(66,'2026-12-25 16:05:16');
INSERT INTO schema_info VALUES(67,'2026-12-25 16:05:16');
CREATE TABLE chats (
			jid VARCHAR(255) NOT NULL,
			device_id VARCHAR(255) NOT NULL DEFAULT '',
			name VARCHAR(255) NOT NULL,
			last_message_time TIMESTAMP NOT NULL,
			ephemeral_expiration INTEGER DEFAULT 0,
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, archived BOOLEAN DEFAULT FALSE,
			PRIMARY KEY (jid, device_id)
		);
INSERT INTO chats VALUES('6281100001002@s.whatsapp.net','6281100001001:7@s.whatsapp.net','The office','2026-12-20 08:30:00+00:00',0,'2026-12-25 16:08:04','2026-12-25 16:08:04',0);
INSERT INTO chats VALUES('120363000000001001@g.us','6281100001001:7@s.whatsapp.net','Morning shift','2026-12-21 05:00:00+00:00',604800,'2026-12-25 16:08:04','2026-12-25 16:08:04',1);
CREATE TABLE messages (
			id VARCHAR(255) NOT NULL,
			chat_jid VARCHAR(255) NOT NULL,
			device_id VARCHAR(255) NOT NULL DEFAULT '',
			sender VARCHAR(255) NOT NULL,
			content TEXT,
			timestamp TIMESTAMP NOT NULL,
			is_from_me BOOLEAN DEFAULT FALSE,
			media_type VARCHAR(50),
			filename VARCHAR(255),
			url TEXT,
			media_key BLOB,
			file_sha256 BLOB,
			file_enc_sha256 BLOB,
			file_length INTEGER DEFAULT 0,
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, call_metadata TEXT DEFAULT '', referral_metadata TEXT DEFAULT '', direct_path TEXT DEFAULT '', context_metadata TEXT DEFAULT '',
			PRIMARY KEY (id, chat_jid, device_id)
		);
INSERT INTO messages VALUES('3EB0AAAAAAAAAAAAAA01','6281100001002@s.whatsapp.net','6281100001001:7@s.whatsapp.net','6281100001002@s.whatsapp.net','Can you deliver twenty cups at nine?','2026-12-20 08:00:00+00:00',0,'','','',NULL,NULL,NULL,0,'2026-12-25 16:08:04','2026-12-25 16:08:04','','','','');
INSERT INTO messages VALUES('3EB0AAAAAAAAAAAAAA02','6281100001002@s.whatsapp.net','6281100001001:7@s.whatsapp.net','6281100001001@s.whatsapp.net','Yes, see you at nine.','2026-12-20 08:10:00.5+00:00',1,'','','',NULL,NULL,NULL,0,'2026-12-25 16:08:04','2026-12-25 16:08:04','','','','');
INSERT INTO messages VALUES('3EB0AAAAAAAAAAAAAA03','6281100001002@s.whatsapp.net','6281100001001:7@s.whatsapp.net','6281100001002@s.whatsapp.net','The way to our door','2026-12-20 08:30:00+00:00',0,'image','','https://mmg.whatsapp.net/v/t62.7118-24/made-up.enc',X'a39da8854c9805cb6cea81d9f7c28911f6e1a25a33c12c6f1b561c978e98abad',X'fdcab79f831abac362e62415405df685375d3dc171b5c3804a353137147f3355',X'11366810c0590d79f128324416587f8d790abae8e51ea112ba78d94973c92f94',48213,'2026-12-25 16:08:04','2026-12-25 16:08:04','','','/v/t62.7118-24/made-up.enc','');
INSERT INTO messages VALUES('3EB0AAAAAAAAAAAAAA04','120363000000001001@g.us','6281100001001:7@s.whatsapp.net','100000000001002@lid','I open at five.','2026-12-21 05:00:00+00:00',0,'','','',NULL,NULL,NULL,0,'2026-12-25 16:08:04','2026-12-25 16:08:04','','','','');
CREATE TABLE devices (
			device_id VARCHAR(255) PRIMARY KEY,
			display_name VARCHAR(255) DEFAULT '',
			jid VARCHAR(255) DEFAULT '',
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
		, webhook_url TEXT DEFAULT NULL, webhook_secret TEXT DEFAULT '', webhook_events TEXT DEFAULT '', webhook_insecure_skip_verify BOOLEAN DEFAULT FALSE, ad_jid VARCHAR(255) DEFAULT '', webhook_headers TEXT DEFAULT '', proxy_url TEXT DEFAULT '', last_paired_jid TEXT NOT NULL DEFAULT '', paired_at TEXT);
INSERT INTO devices VALUES('6281100001001:7@s.whatsapp.net','Kopi Senja','6281100001001@s.whatsapp.net','2026-12-25 16:05:16.280445701+00:00','2026-12-25 16:05:16.282299923+00:00','https://example.com/hook','shop-secret','message,message.ack',0,'6281100001001:7@s.whatsapp.net','{"X-Tenant":"42"}','','6281100001001@s.whatsapp.net','2026-12-25 16:05:16.280457168+00:00');
CREATE TABLE message_reactions (
			message_id VARCHAR(255) NOT NULL,
			chat_jid VARCHAR(255) NOT NULL,
			device_id VARCHAR(255) NOT NULL DEFAULT '',
			reactor_jid VARCHAR(255) NOT NULL,
			emoji TEXT NOT NULL DEFAULT '',
			is_from_me BOOLEAN DEFAULT FALSE,
			reaction_timestamp TIMESTAMP NOT NULL,
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			PRIMARY KEY (message_id, reactor_jid, device_id)
		);
CREATE TABLE message_edits (
			original_message_id VARCHAR(255) NOT NULL,
			edit_event_id VARCHAR(255) NOT NULL,
			chat_jid VARCHAR(255) NOT NULL,
			device_id VARCHAR(255) NOT NULL DEFAULT '',
			editor VARCHAR(255) DEFAULT '',
			previous_content TEXT DEFAULT '',
			new_content TEXT DEFAULT '',
			edited_at TIMESTAMP NOT NULL,
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			PRIMARY KEY (original_message_id, edit_event_id, device_id),
			FOREIGN KEY (original_message_id, chat_jid, device_id) REFERENCES messages(id, chat_jid, device_id) ON DELETE CASCADE
		);
CREATE TABLE chatwoot_message_links (
			device_id VARCHAR(255) NOT NULL DEFAULT '',
			wa_message_id VARCHAR(255) NOT NULL,
			wa_chat_jid VARCHAR(255) NOT NULL DEFAULT '',
			chatwoot_message_id INTEGER NOT NULL DEFAULT 0,
			chatwoot_conversation_id INTEGER NOT NULL DEFAULT 0,
			chatwoot_inbox_id INTEGER NOT NULL DEFAULT 0,
			chatwoot_contact_inbox_source_id VARCHAR(255) NOT NULL DEFAULT '',
			source_id VARCHAR(255) NOT NULL DEFAULT '',
			direction VARCHAR(20) NOT NULL DEFAULT '',
			is_read BOOLEAN DEFAULT FALSE,
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP, chatwoot_config_id INTEGER NOT NULL DEFAULT 0, chatwoot_account_id INTEGER NOT NULL DEFAULT 0,
			PRIMARY KEY (device_id, wa_message_id)
		);
CREATE TABLE chatwoot_forward_queue (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			device_id VARCHAR(255) NOT NULL DEFAULT '',
			event_name VARCHAR(80) NOT NULL DEFAULT '',
			wa_message_id VARCHAR(255) NOT NULL DEFAULT '',
			payload_json TEXT NOT NULL DEFAULT '',
			attempts INTEGER NOT NULL DEFAULT 0,
			last_error TEXT NOT NULL DEFAULT '',
			next_attempt_at TIMESTAMP NOT NULL,
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			UNIQUE(device_id, event_name, wa_message_id)
		);
CREATE TABLE chatwoot_device_configs (
			id INTEGER PRIMARY KEY AUTOINCREMENT,
			device_id VARCHAR(255) NOT NULL DEFAULT '',
			device_jid VARCHAR(255) NOT NULL DEFAULT '',
			chatwoot_url VARCHAR(512) NOT NULL DEFAULT '',
			account_id INTEGER NOT NULL DEFAULT 0,
			inbox_id INTEGER NOT NULL DEFAULT 0,
			api_token TEXT NOT NULL DEFAULT '',
			enabled BOOLEAN NOT NULL DEFAULT 1,
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
		, webhook_secret TEXT NOT NULL DEFAULT '');
CREATE TABLE poll_definitions (
			device_id VARCHAR(255) NOT NULL DEFAULT '',
			chat_jid VARCHAR(255) NOT NULL,
			poll_message_id VARCHAR(255) NOT NULL,
			question TEXT NOT NULL DEFAULT '',
			options_json TEXT NOT NULL DEFAULT '[]',
			selectable_option_count INTEGER NOT NULL DEFAULT 0,
			version VARCHAR(16) NOT NULL DEFAULT '',
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			PRIMARY KEY (device_id, chat_jid, poll_message_id)
		);
CREATE TABLE scheduled_sends (
			id VARCHAR(64) PRIMARY KEY,
			device_id VARCHAR(255) NOT NULL,
			message_type VARCHAR(32) NOT NULL,
			payload_json TEXT NOT NULL,
			assets_json TEXT NOT NULL DEFAULT '{}',
			phone VARCHAR(255) NOT NULL DEFAULT '',
			summary TEXT NOT NULL DEFAULT '',
			scheduled_at TIMESTAMP NOT NULL,
			next_run_at TIMESTAMP NOT NULL,
			timezone VARCHAR(128) NOT NULL,
			recurrence VARCHAR(16) NOT NULL DEFAULT 'once',
			weekdays_json TEXT NOT NULL DEFAULT '[]',
			day_of_month INTEGER NOT NULL DEFAULT 0,
			end_at TIMESTAMP NULL,
			occurrence_limit INTEGER NOT NULL DEFAULT 0,
			occurrence_count INTEGER NOT NULL DEFAULT 0,
			attempts INTEGER NOT NULL DEFAULT 0,
			status VARCHAR(16) NOT NULL DEFAULT 'active',
			lease_token VARCHAR(64) NOT NULL DEFAULT '',
			lease_until TIMESTAMP NULL,
			last_run_at TIMESTAMP NULL,
			last_message_id VARCHAR(255) NOT NULL DEFAULT '',
			last_error TEXT NOT NULL DEFAULT '',
			created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
			updated_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP
		, pending_message_id VARCHAR(255) NOT NULL DEFAULT '', legacy_attempt_unknown BOOLEAN NOT NULL DEFAULT FALSE, pending_poll_secret BLOB);
CREATE TABLE blasts (
			id TEXT PRIMARY KEY NOT NULL,
			device_id TEXT NOT NULL,
			account TEXT NOT NULL,
			name TEXT NOT NULL,
			message_type TEXT NOT NULL,
			asset_json TEXT NOT NULL,
			request_hash TEXT NOT NULL,
			interval_seconds INTEGER NOT NULL CHECK(interval_seconds BETWEEN 2 AND 60),
			scheduled_at TIMESTAMP NOT NULL,
			created_at TIMESTAMP NOT NULL,
			updated_at TIMESTAMP NOT NULL,
			status TEXT NOT NULL DEFAULT 'queued',
			last_error TEXT NOT NULL DEFAULT '',
			pending INTEGER NOT NULL,
			sending INTEGER NOT NULL DEFAULT 0,
			sent INTEGER NOT NULL DEFAULT 0,
			failed INTEGER NOT NULL DEFAULT 0,
			unknown INTEGER NOT NULL DEFAULT 0,
			cancelled INTEGER NOT NULL DEFAULT 0
		);
CREATE TABLE blast_cooldowns (account TEXT PRIMARY KEY NOT NULL, next_at TIMESTAMP NOT NULL);
CREATE TABLE blast_recipients (
			blast_id TEXT NOT NULL REFERENCES blasts(id) ON DELETE CASCADE,
			row_num INTEGER NOT NULL,
			phone TEXT NOT NULL,
			message TEXT NOT NULL,
			status TEXT NOT NULL DEFAULT 'pending',
			message_id TEXT NOT NULL DEFAULT '',
			last_error TEXT NOT NULL DEFAULT '',
			sent_at TIMESTAMP, resolved_jid TEXT,
			PRIMARY KEY (blast_id, row_num)
		);
CREATE TABLE labels (
	device_id TEXT NOT NULL,
	id TEXT NOT NULL,
	name TEXT NOT NULL,
	color INTEGER NOT NULL,
	type TEXT NOT NULL,
	deleted BOOLEAN NOT NULL,
	action BLOB NOT NULL,
	updated_at INTEGER NOT NULL,
	PRIMARY KEY (device_id, id)
);
CREATE TABLE chat_labels (
	device_id TEXT NOT NULL,
	chat_jid TEXT NOT NULL,
	label_id TEXT NOT NULL,
	labeled BOOLEAN NOT NULL,
	updated_at INTEGER NOT NULL, alias_jid TEXT NOT NULL DEFAULT '',
	PRIMARY KEY (device_id, chat_jid, label_id)
);
DELETE FROM sqlite_sequence;
CREATE INDEX idx_messages_chat_jid ON messages(chat_jid);
CREATE INDEX idx_messages_device ON messages(device_id);
CREATE INDEX idx_messages_timestamp ON messages(timestamp);
CREATE INDEX idx_messages_media_type ON messages(media_type);
CREATE INDEX idx_messages_sender ON messages(sender);
CREATE INDEX idx_chats_last_message ON chats(last_message_time);
CREATE INDEX idx_chats_name ON chats(name);
CREATE INDEX idx_devices_created_at ON devices(created_at);
CREATE INDEX idx_message_reactions_lookup ON message_reactions(device_id, chat_jid, message_id);
CREATE INDEX idx_message_edits_original ON message_edits(original_message_id);
CREATE INDEX idx_message_edits_device ON message_edits(device_id);
CREATE INDEX idx_message_edits_edited_at ON message_edits(edited_at);
CREATE INDEX idx_chatwoot_links_chatwoot_id ON chatwoot_message_links(device_id, chatwoot_message_id);
CREATE INDEX idx_chatwoot_links_source_id ON chatwoot_message_links(device_id, source_id);
CREATE INDEX idx_chatwoot_links_conversation ON chatwoot_message_links(chatwoot_conversation_id, updated_at);
CREATE INDEX idx_chatwoot_links_unread ON chatwoot_message_links(device_id, wa_chat_jid, direction, is_read, updated_at, created_at);
CREATE INDEX idx_chatwoot_forward_queue_due ON chatwoot_forward_queue(next_attempt_at, id);
CREATE UNIQUE INDEX idx_chatwoot_device_configs_device ON chatwoot_device_configs(device_id);
CREATE UNIQUE INDEX idx_chatwoot_device_configs_jid ON chatwoot_device_configs(device_jid) WHERE device_jid <> '';
CREATE UNIQUE INDEX idx_chatwoot_device_configs_inbox ON chatwoot_device_configs(chatwoot_url, account_id, inbox_id);
CREATE INDEX idx_chatwoot_links_conversation_account ON chatwoot_message_links(chatwoot_conversation_id, chatwoot_account_id, updated_at);
CREATE INDEX idx_chatwoot_links_config ON chatwoot_message_links(chatwoot_config_id);
CREATE INDEX idx_messages_chat_device_timestamp ON messages(chat_jid, device_id, timestamp);
CREATE INDEX idx_scheduled_sends_due ON scheduled_sends(status, next_run_at);
CREATE INDEX idx_scheduled_sends_device ON scheduled_sends(device_id, status, next_run_at);
CREATE TRIGGER messages_legacy_time_insert AFTER INSERT ON messages
	WHEN ltrim(substr(NEW.timestamp, 20), '.0123456789') <> '+00:00'
	BEGIN
		UPDATE messages SET timestamp = (
			WITH stamp(seconds, tail) AS (
				SELECT substr(NEW.timestamp, 1, 19), substr(NEW.timestamp, 20)
			), parts(seconds, tail, zone) AS (
				SELECT seconds, tail, ltrim(tail, '.0123456789') FROM stamp
			)
			SELECT datetime(seconds || CASE
				-- modernc writes " -0500 EST", mattn writes "-05:00".
				WHEN zone GLOB ' [+-][0-9][0-9][0-9][0-9] *'
					THEN substr(zone, 2, 3) || ':' || substr(zone, 5, 2)
				ELSE zone END)
				|| substr(tail, 1, length(tail) - length(zone)) || '+00:00'
			FROM parts
		) WHERE rowid = NEW.rowid;
	END
;
CREATE TRIGGER messages_legacy_time_update AFTER UPDATE OF timestamp ON messages
	WHEN ltrim(substr(NEW.timestamp, 20), '.0123456789') <> '+00:00'
	BEGIN
		UPDATE messages SET timestamp = (
			WITH stamp(seconds, tail) AS (
				SELECT substr(NEW.timestamp, 1, 19), substr(NEW.timestamp, 20)
			), parts(seconds, tail, zone) AS (
				SELECT seconds, tail, ltrim(tail, '.0123456789') FROM stamp
			)
			SELECT datetime(seconds || CASE
				-- modernc writes " -0500 EST", mattn writes "-05:00".
				WHEN zone GLOB ' [+-][0-9][0-9][0-9][0-9] *'
					THEN substr(zone, 2, 3) || ':' || substr(zone, 5, 2)
				ELSE zone END)
				|| substr(tail, 1, length(tail) - length(zone)) || '+00:00'
			FROM parts
		) WHERE rowid = NEW.rowid;
	END
;
CREATE INDEX idx_chats_device_activity
			ON chats(device_id, last_message_time DESC, jid, archived);
CREATE INDEX idx_messages_device_calls
			ON messages(device_id, timestamp DESC, id DESC, chat_jid) WHERE media_type = 'call';
CREATE INDEX idx_blasts_device ON blasts(device_id, created_at DESC, id);
CREATE INDEX idx_blasts_queue ON blasts(device_id, (sending+sent+failed+unknown>0) DESC, scheduled_at, created_at, id)
			WHERE status IN ('queued','running','paused');
CREATE INDEX idx_blasts_due ON blasts(scheduled_at, created_at, id)
			WHERE status IN ('queued','running');
CREATE UNIQUE INDEX idx_blasts_sending ON blasts(account) WHERE sending = 1;
CREATE INDEX idx_blast_recipients_status ON blast_recipients(blast_id, status, row_num);
CREATE UNIQUE INDEX idx_blast_recipients_message ON blast_recipients(blast_id, message_id)
			WHERE message_id <> '';
CREATE UNIQUE INDEX idx_blast_recipients_resolved ON blast_recipients(blast_id, resolved_jid)
			WHERE resolved_jid IS NOT NULL;
CREATE INDEX chat_labels_alias ON chat_labels (device_id, alias_jid, label_id);
COMMIT;
