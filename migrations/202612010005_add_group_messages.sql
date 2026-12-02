ALTER TABLE chat_messages
    ADD COLUMN group_id BIGINT UNSIGNED NULL,
    ADD INDEX chat_by_group (group_id, id),
    ADD CONSTRAINT chat_message_group_fk FOREIGN KEY (group_id) REFERENCES chat_groups (id) ON DELETE CASCADE;
