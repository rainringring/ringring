CREATE TABLE chat_message_recalls (
    id BIGINT UNSIGNED NOT NULL AUTO_INCREMENT PRIMARY KEY,
    message_id BIGINT UNSIGNED NOT NULL,
    recalled_at TIMESTAMP(6) NOT NULL DEFAULT CURRENT_TIMESTAMP(6),
    body_hash BINARY(32) NULL,
    UNIQUE KEY chat_recall_message (message_id),
    CONSTRAINT chat_recall_message_fk FOREIGN KEY (message_id) REFERENCES chat_messages (id) ON DELETE CASCADE
) ENGINE=InnoDB;
