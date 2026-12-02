ALTER TABLE chat_messages
    ADD COLUMN client_message_id BINARY(16) NULL,
    ADD UNIQUE KEY chat_sender_client_message (sender_id, client_message_id);
