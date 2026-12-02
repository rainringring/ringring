export function createOutbox() {
    const entries = new Map();
    let storageKey;

    function start(userId) {
        entries.clear();
        storageKey = "rust-chat-outbox:" + userId;
        try {
            for (const item of JSON.parse(sessionStorage.getItem(storageKey)) || []) {
                if (typeof item?.thread === "string" && typeof item.payload?.text === "string" &&
                    /^[a-f0-9]{32}$/.test(item.payload.client_message_id)) {
                    item.status = "failed";
                    entries.set(item.payload.client_message_id, item);
                }
            }
        } catch {}
    }

    function save() {
        try {
            if (entries.size > 0) {
                const stored = [...entries.values()].map(({ thread, payload }) => ({ thread, payload }));
                sessionStorage.setItem(storageKey, JSON.stringify(stored));
            } else sessionStorage.removeItem(storageKey);
        } catch {}
    }

    function add(thread, payload) {
        const bytes = crypto.getRandomValues(new Uint8Array(16));
        const id = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
        const item = { thread, payload: { ...payload, client_message_id: id }, status: "sending" };
        entries.set(id, item);
        save();
        return item;
    }

    function remove(id) {
        if (!entries.delete(id)) return false;
        save();
        return true;
    }

    return {
        start,
        add,
        remove,
        has: (item) => entries.get(item.payload.client_message_id) === item,
        list: (thread) => [...entries.values()].filter((item) => item.thread === thread),
        clear: () => entries.clear(),
    };
}
