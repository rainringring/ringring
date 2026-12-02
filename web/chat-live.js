export function startLiveUpdates(request, onEvent, onExpired) {
    const controller = new AbortController();
    const { signal } = controller;
    let connected = false;
    let retryTimer;
    let retryDelay = 1000;

    async function connect() {
        try {
            const stream = await request("/api/chat/events", "GET", undefined, { signal, stream: true });
            const reader = stream.pipeThrough(new TextDecoderStream()).getReader();
            let buffer = "";
            while (!signal.aborted) {
                const { done, value } = await reader.read();
                if (done) break;
                buffer += value;
                let boundary;
                while ((boundary = /\r?\n\r?\n/.exec(buffer))) {
                    let event;
                    let data;
                    for (const line of buffer.slice(0, boundary.index).split(/\r?\n/)) {
                        if (line.startsWith("event:")) event = line.slice(6).trim();
                        if (line.startsWith("data:")) data = line.slice(5).trim();
                    }
                    buffer = buffer.slice(boundary.index + boundary[0].length);
                    if (event === "ready") {
                        connected = true;
                        retryDelay = 1000;
                    }
                    if (event) onEvent(event, data);
                }
            }
        } catch (error) {
            if (!signal.aborted && error.status === 401) {
                onExpired();
                return;
            }
        } finally {
            connected = false;
        }
        if (!signal.aborted) {
            retryTimer = setTimeout(connect, retryDelay);
            retryDelay = Math.min(retryDelay * 2, 10000);
        }
    }

    connect();
    return {
        get connected() { return connected; },
        stop() {
            clearTimeout(retryTimer);
            controller.abort();
        },
    };
}
