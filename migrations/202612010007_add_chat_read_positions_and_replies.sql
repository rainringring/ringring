ALTER TABLE chat_messages
    ADD COLUMN reply_to_id BIGINT UNSIGNED NULL,
    ADD CONSTRAINT chat_reply_fk FOREIGN KEY (reply_to_id) REFERENCES chat_messages (id) ON DELETE SET NULL,
    ADD INDEX chat_by_room (recipient_id, group_id, id);

CREATE TABLE chat_read_positions (
    user_id BIGINT UNSIGNED NOT NULL,
    kind ENUM('room', 'direct', 'group') NOT NULL,
    target_id BIGINT UNSIGNED NOT NULL,
    last_read_id BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (user_id, kind, target_id),
    CONSTRAINT chat_read_user_fk FOREIGN KEY (user_id) REFERENCES users (id) ON DELETE CASCADE
) ENGINE=InnoDB;

-- Serialize message ID allocation and commits within each conversation.
CREATE TABLE chat_message_order (
    kind ENUM('room', 'direct', 'group') NOT NULL,
    first_id BIGINT UNSIGNED NOT NULL,
    second_id BIGINT UNSIGNED NOT NULL,
    PRIMARY KEY (kind, first_id, second_id)
) ENGINE=InnoDB;
