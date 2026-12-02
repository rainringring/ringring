import { createChatSocial, makeContactButton, userIdentity } from "/assets/chat-social.js";
import { startLiveUpdates } from "/assets/chat-live.js";
import { createOutbox } from "/assets/chat-outbox.js";

const byId = (id) => document.getElementById(id);
const dateTime = new Intl.DateTimeFormat("zh-CN", { dateStyle: "short", timeStyle: "short" });
const formatTime = (value) => dateTime.format(new Date(value));
const threadKey = ({ kind, id }) => kind + "/" + id;
const recalledLabel = "消息已撤回";

export function createChat(request, onExpired) {
    const view = byId("chat-view");
    const heading = byId("chat-heading");
    const identity = byId("chat-identity");
    const history = byId("chat-history");
    const messages = byId("message-list");
    const pendingList = byId("outbox-list");
    const outbox = createOutbox();
    const empty = byId("messages-empty");
    const older = byId("older-messages");
    const room = byId("public-room");
    const sections = [...view.querySelectorAll("[data-section]")];
    const filters = [...view.querySelectorAll("[data-filter]")];
    const details = byId("group-details");
    const members = byId("show-members");
    const mobile = window.matchMedia("(max-width: 54rem)");
    const contacts = byId("conversation-list");
    const contactLists = ["direct", "group"].map((kind) => ({
        kind, panel: byId(kind + "-section"), list: byId(kind + "-list"), empty: byId(kind + "-empty"),
    }));
    const composer = byId("chat-compose");
    const text = byId("message-text");
    const send = byId("send-message");
    const feedback = byId("chat-notice");
    const replyDraft = byId("reply-draft");
    const searchPanel = byId("message-search");
    const searchToggle = byId("show-message-search");
    const searchForm = byId("message-search-form");
    const searchInput = byId("message-query");
    const searchStatus = byId("message-search-status");
    const searchResults = byId("message-search-results");
    const moreResults = byId("more-search-results");
    const returnLatest = byId("return-latest");
    const drafts = new Map();
    const sending = new Map();
    const publicThread = { kind: "room", id: 0 };
    let section;
    let account;
    let conversation;
    let summaries = [];
    let summarySnapshot;
    let summaryRequest;
    let summariesDirty;
    let live;
    let timer;
    let lastSync;
    let lastSocial;
    let visibleSearch;

    const social = createChatSocial(request, onExpired, {
        openGroup: (group) => {
            openConversation({ ...group, kind: "group" });
            refreshSummaries();
        },
        openDirect: (peer) => openConversation({ ...peer, kind: "direct", name: peer.display_name }),
        onGroupChanged: (group) => {
            updateCurrentGroup(group);
            refreshSummaries();
        },
        onGroupLeft: (group) => {
            if (conversation?.group?.id === group.id) exitGroup("已退出群聊。");
            refreshSummaries();
        },
    });

    function start(profile, focusHeading) {
        account = profile;
        outbox.start(profile.id);
        view.hidden = false;
        social.start(profile);
        setFilter("all");
        setSection("chats");
        openConversation(publicThread, false);
        if (focusHeading) (mobile.matches ? sections[0] : heading).focus();
        sync();
        lastSocial = Date.now();
        live = startLiveUpdates(request, (event, key) => {
            if (account !== profile) return;
            if (event === "group") {
                if (conversation?.key === key) {
                    conversation.groupListed = true;
                    social.refreshMembers(true);
                }
                sync(key);
            } else if (event === "recall") {
                refreshSummaries();
                if (conversation?.key === key) refreshRecalls(conversation);
            } else if (event === "overview") refreshSummaries();
            else sync(event === "change" ? key : undefined);
        }, () => { if (account === profile) onExpired(); });
        schedule(profile);
    }

    function stop() {
        clearTimeout(timer);
        live?.stop();
        live = undefined;
        account = undefined;
        conversation = undefined;
        summaryRequest = undefined;
        summarySnapshot = undefined;
        summariesDirty = false;
        summaries = [];
        social.stop();
        drafts.clear();
        sending.clear();
        outbox.clear();
        pendingList.replaceChildren();
        for (const { list } of contactLists) list.replaceChildren();
        messages.replaceChildren();
        composer.reset();
        closeSearch();
        view.hidden = true;
    }

    function setView(next) {
        view.dataset.view = next;
        details.hidden = next !== "details";
        members.setAttribute("aria-expanded", String(!details.hidden));
    }

    function setSection(next, inviting = false) {
        section = next;
        for (const button of sections) {
            const active = button.dataset.section === next;
            button.setAttribute("aria-pressed", String(active));
            byId(button.getAttribute("aria-controls")).hidden = !active;
        }
        if (next === "search") social.setInviting(inviting);
        setView("sidebar");
        if (next === "search" && account) byId("chat-search").focus();
    }

    function setFilter(next) {
        for (const button of filters) {
            button.setAttribute("aria-pressed", String(button.dataset.filter === next));
        }
        room.hidden = next !== "all";
        for (const { kind, panel } of contactLists) panel.hidden = next !== "all" && next !== kind;
        renderSummaries();
    }

    for (const button of sections) button.addEventListener("click", () => setSection(button.dataset.section));
    for (const button of filters) button.addEventListener("click", () => setFilter(button.dataset.filter));
    byId("find-friends").addEventListener("click", () => setSection("search"));
    byId("invite-member").addEventListener("click", () => setSection("search", true));
    byId("back-to-sidebar").addEventListener("click", () => {
        setView("sidebar");
        sections.find((button) => button.dataset.section === section).focus();
    });
    members.addEventListener("click", () => {
        setView("details");
        social.refreshMembers();
        byId("members-heading").focus();
    });
    byId("close-members").addEventListener("click", () => {
        setView("thread");
        markRead(conversation);
        members.focus();
    });
    room.addEventListener("click", () => openConversation(publicThread));
    document.addEventListener("visibilitychange", () => {
        if (!document.hidden && account) {
            sync();
            markRead(conversation);
        }
    });
    window.addEventListener("online", () => { if (account) sync(); });

    function sync(key) {
        if (!key) lastSync = Date.now();
        refreshSummaries();
        if (!key || key === conversation?.key) refreshMessages(conversation);
        if (!key) refreshRecalls(conversation);
    }

    function schedule(profile) {
        timer = setTimeout(async () => {
            if (account !== profile) return;
            if (!document.hidden) {
                if (!live?.connected || Date.now() - lastSync >= 20000) sync();
                else if (conversation?.recallDirty && navigator.onLine) refreshRecalls(conversation);
                if (Date.now() - lastSocial >= 10000) {
                    lastSocial = Date.now();
                    await Promise.all([social.refresh(), social.refreshMembers()]);
                }
            }
            if (account === profile) schedule(profile);
        }, 2500);
    }

    async function refreshSummaries() {
        const profile = account;
        if (!profile) return;
        summariesDirty = true;
        if (summaryRequest) return;
        const pending = Symbol();
        summaryRequest = pending;
        try {
            while (account === profile && summariesDirty) {
                summariesDirty = false;
                const items = await request("/api/chat/conversations");
                if (account !== profile) return;
                const snapshot = JSON.stringify(items);
                if (snapshot !== summarySnapshot) {
                    summarySnapshot = snapshot;
                    summaries = items;
                    renderSummaries();
                }
                if (conversation?.group) {
                    const group = items.find((item) => threadKey(item) === conversation.key);
                    if (group) {
                        conversation.groupListed = true;
                        updateCurrentGroup(group);
                    } else if (conversation.groupListed) {
                        exitGroup("你已不在该群聊中。");
                    }
                }
            }
        } catch (error) {
            if (account === profile && error.status === 401) onExpired();
        } finally {
            if (summaryRequest === pending) summaryRequest = undefined;
        }
    }

    function renderSummary(button, item) {
        const title = document.createElement("span");
        title.className = "summary-title";
        title.textContent = item.kind === "room" ? "公共聊天室" : item.name + " · #" + item.id;
        if (item.username) title.title = userIdentity(item);
        const label = document.createElement("span");
        label.className = "summary-label";
        label.append(title);
        if (item.sent_at) {
            const time = document.createElement("time");
            time.dateTime = item.sent_at;
            time.textContent = formatTime(item.sent_at);
            label.append(time);
        }
        const detail = document.createElement("span");
        detail.className = "summary-detail";
        const preview = document.createElement("span");
        preview.className = "summary-preview";
        preview.textContent = item.last_message_recalled ? recalledLabel :
            item.preview || (item.kind === "room" ? "暂无消息" : "群聊 #" + item.id);
        detail.append(preview);
        if (item.unread) {
            const badge = document.createElement("span");
            badge.className = "nav-count";
            badge.textContent = item.unread > 99 ? "99+" : item.unread;
            badge.setAttribute("aria-label", item.unread + " 条未读消息");
            detail.append(badge);
        }
        button.replaceChildren(label, detail);
        button.dataset.thread = threadKey(item);
    }

    function renderSummaries() {
        renderSummary(room, summaries.find((item) => item.kind === "room") || publicThread);
        const focusedKey = contacts.contains(document.activeElement) && document.activeElement.dataset.thread;
        let focusedButton;
        for (const { kind, list, empty } of contactLists) {
            const rows = summaries.filter((item) => item.kind === kind).map((item) => {
                const row = document.createElement("li");
                const button = makeContactButton(item.name, "", () => openConversation(item));
                renderSummary(button, item);
                if (button.dataset.thread === focusedKey) focusedButton = button;
                row.append(button);
                return row;
            });
            list.replaceChildren(...rows);
            empty.hidden = rows.length > 0;
        }
        highlightContact();
        focusedButton?.focus({ preventScroll: true });
    }

    function highlightContact() {
        for (const button of [room, ...contacts.querySelectorAll("button[data-thread]")]) {
            button.setAttribute("aria-pressed", String(button.dataset.thread === conversation?.key));
        }
    }

    function draftFor(current) {
        if (drafts.has(current.key)) return drafts.get(current.key);
        let draft = { text: "", reply: null };
        try {
            const saved = JSON.parse(localStorage.getItem(current.draftKey));
            if (typeof saved?.text === "string") draft = saved;
        } catch {}
        drafts.set(current.key, draft);
        return draft;
    }

    function saveDraft(current, draft) {
        drafts.set(current.key, draft);
        try {
            if (draft.text || draft.reply) localStorage.setItem(current.draftKey, JSON.stringify(draft));
            else localStorage.removeItem(current.draftKey);
        } catch {}
    }

    function renderDraft(current) {
        const draft = draftFor(current);
        text.value = draft.text;
        renderReplyDraft(current);
    }

    function renderReplyDraft(current) {
        const draft = draftFor(current);
        replyDraft.hidden = !draft.reply;
        if (!draft.reply) {
            byId("reply-draft-label").textContent = "";
            return;
        }
        const original = current.items.get(draft.reply.id);
        const preview = current.recalled.has(draft.reply.id) ? recalledLabel :
            original ? [...original.text].slice(0, 160).join("") : "引用了一条消息";
        byId("reply-draft-label").textContent = draft.reply.sender + " · " + preview;
    }

    function showFeedback(message = "") {
        feedback.textContent = message;
        feedback.dataset.error = String(Boolean(message));
    }

    function updateCurrentGroup(group) {
        if (conversation?.group?.id !== group.id) return;
        conversation.group = group;
        heading.textContent = group.name;
        social.updateGroup(group);
    }

    function exitGroup(message) {
        setSection("chats");
        setFilter("all");
        openConversation(publicThread, !mobile.matches);
        const status = byId("social-notice");
        status.textContent = message;
        status.dataset.error = "false";
    }

    function updateControls() {
        const available = Boolean(conversation?.ready && !conversation.unavailable);
        text.disabled = !available;
        send.disabled = !available || sending.has(conversation.key);
        older.hidden = !conversation?.hasMore;
        older.disabled = Boolean(conversation?.loadingOlder);
        searchToggle.disabled = !available;
        returnLatest.hidden = !conversation?.anchor;
    }

    function openConversation(thread, activate = true) {
        const key = threadKey(thread);
        const wasHidden = mobile.matches && view.dataset.view !== "thread";
        if (activate) setView("thread");
        if (conversation?.key === key && !conversation.unavailable) {
            if (wasHidden && !conversation.anchor) history.scrollTop = history.scrollHeight;
            markRead(conversation);
            if (activate) heading.focus();
            return;
        }
        const path = thread.kind === "group" ? "/api/chat/groups/" + thread.id + "/messages"
            : thread.kind === "direct" ? "/api/chat/direct/id/" + thread.id : "/api/chat/room";
        const current = {
            key, path,
            group: thread.kind === "group" ? thread : null,
            groupListed: thread.kind === "group" && summaries.some((item) => threadKey(item) === key),
            generation: 0,
            threadPath: "/api/chat/threads/" + key,
            draftKey: "rust-chat-draft:" + account.id + ":" + key,
            items: new Map(),
            rows: new Map(),
            recalled: new Map(),
        };
        conversation = current;
        heading.textContent = thread.name || "公共聊天室";
        identity.textContent = thread.kind === "group" ? "群聊 #" + thread.id : thread.kind === "direct"
            ? userIdentity(thread) : "所有注册用户均可参与";
        members.hidden = thread.kind !== "group";
        social.select(thread.kind === "group" ? thread : null, thread.kind === "direct" ? thread : null);
        highlightContact();
        closeSearch();
        messages.replaceChildren();
        renderOutbox(current);
        empty.textContent = "正在加载消息…";
        empty.hidden = !pendingList.hidden;
        renderDraft(current);
        showFeedback();
        updateControls();
        refreshMessages(current);
        if (activate) heading.focus();
    }

    function atBottom() {
        return history.clientHeight > 0 && history.scrollHeight - history.scrollTop - history.clientHeight < 72;
    }

    async function refreshMessages(current) {
        if (!current || current.unavailable || current.anchor || current.jumping) return;
        current.dirty = true;
        if (current.loading) return;
        current.loading = true;
        try {
            while (current.dirty && conversation === current && !current.anchor && !current.jumping) {
                current.dirty = false;
                const initial = !current.ready;
                const after = current.latestId;
                const generation = current.generation;
                if (current.recallCursor === undefined) {
                    const head = await request(current.threadPath + "/recalls");
                    if (conversation !== current) return;
                    current.recallCursor = head.cursor;
                }
                const page = await request(after ? current.path + "?after=" + after : current.path);
                if (conversation !== current || current.anchor || current.jumping) return;
                if (generation !== current.generation) continue;
                if (!after) {
                    current.cursor = page.messages[0]?.id;
                    current.hasMore = page.has_more;
                } else if (page.has_more) {
                    current.dirty = true;
                }
                current.latestId = page.messages.at(-1)?.id ?? after;
                if (mergeMessages(current, page.messages) || initial) renderMessages(current, initial || atBottom());
                if (current.refreshFailed) showFeedback();
                current.refreshFailed = false;
                current.ready = true;
                if (initial) refreshRecalls(current);
                if (!current.dirty) markRead(current);
            }
        } catch (error) {
            if (conversation !== current || current.anchor || current.jumping) return;
            if (error.status === 401) return onExpired();
            if (error.status === 404 && current.group) {
                exitGroup("你已不在该群聊中。");
                refreshSummaries();
                return;
            }
            current.unavailable = error.status === 404 || error.status === 400;
            current.refreshFailed = true;
            if (!current.ready) empty.hidden = true;
            showFeedback(current.unavailable ? "该会话无法访问。" : "暂时无法加载消息。");
        } finally {
            current.loading = false;
            if (conversation === current) updateControls();
        }
    }

    async function markRead(current) {
        if (!current || conversation !== current || current.marking || current.anchor || current.jumping ||
            document.hidden || !atBottom() || !current.latestId || current.latestId <= (current.readId || 0)) return;
        const id = current.latestId;
        current.marking = true;
        let succeeded = false;
        try {
            await request(current.threadPath + "/read", "PUT", { message_id: id });
            if (conversation !== current) return;
            current.readId = Math.max(current.readId || 0, id);
            succeeded = true;
            refreshSummaries();
        } catch (error) {
            if (conversation === current && error.status === 401) onExpired();
        } finally {
            current.marking = false;
        }
        if (succeeded && current.latestId > id) markRead(current);
    }

    history.addEventListener("scroll", () => markRead(conversation), { passive: true });

    function mergeMessages(current, items) {
        let changed = false;
        for (const item of items) {
            if (item.recalled_at) current.recalled.set(item.id, item.recalled_at);
            if (item.reply_recalled_at) current.recalled.set(item.reply_to_id, item.reply_recalled_at);
            if (item.client_message_id && outbox.remove(item.client_message_id)) {
                if (sending.get(current.key) === item.client_message_id) sending.delete(current.key);
                changed = true;
            }
            const recalled = current.recalled.get(item.id);
            const replyRecalled = current.recalled.get(item.reply_to_id);
            const before = current.items.get(item.id);
            if (!before || before.recalled_at !== recalled || before.reply_recalled_at !== replyRecalled) {
                const message = recalled ? { ...item, recalled_at: recalled, text: "",
                    reply_to_id: undefined, reply_text: undefined, reply_recalled_at: undefined, reply_sender_display_name: undefined }
                    : replyRecalled ? { ...item, reply_recalled_at: replyRecalled, reply_text: undefined } : item;
                current.items.set(item.id, message);
                current.rows.get(item.id)?.remove();
                current.rows.delete(item.id);
                changed = true;
            }
        }
        return changed;
    }

    async function refreshRecalls(current) {
        if (!current || current !== conversation || current.unavailable) return;
        current.recallDirty = true;
        if (current.recallLoading || !current.ready || current.recallCursor === undefined) return;
        current.recallLoading = true;
        try {
            while (current.recallDirty && conversation === current) {
                current.recallDirty = false;
                const page = await request(current.threadPath + "/recalls?after=" + current.recallCursor);
                if (conversation !== current) return;
                current.recallCursor = page.cursor;
                if (page.has_more) current.recallDirty = true;
                if (!page.recalls.length) continue;
                for (const item of page.recalls) current.recalled.set(item.message_id, item.recalled_at);
                const follow = atBottom();
                if (mergeMessages(current, current.items.values())) renderMessages(current, follow);
                for (const result of [...searchResults.children]) {
                    if (current.recalled.has(Number(result.dataset.messageId))) result.remove();
                }
                if (visibleSearch && searchResults.children.length === 0) {
                    searchStatus.textContent = "没有匹配的消息。";
                }
                renderReplyDraft(current);
            }
        } catch (error) {
            if (conversation !== current) return;
            if (error.status === 401) onExpired();
            else if (error.status === 404 && current.group) exitGroup("你已不在该群聊中。");
            else current.recallDirty = true;
        } finally {
            current.recallLoading = false;
        }
    }

    function renderMessages(current, follow) {
        const sorted = [...current.items.values()].sort((a, b) => a.id - b.id);
        sorted.forEach((message, index) => {
            let row = current.rows.get(message.id);
            if (!row) {
                row = makeMessageRow(current, message);
                current.rows.set(message.id, row);
            }
            if (messages.children[index] !== row) messages.insertBefore(row, messages.children[index] || null);
        });
        empty.textContent = "还没有消息。";
        renderReplyDraft(current);
        renderOutbox(current);
        if (follow) history.scrollTop = history.scrollHeight;
    }

    function makeMessageRow(current, message) {
        const row = document.createElement("li");
        row.className = message.sender_id === account.id ? "message own-message" : "message";
        row.tabIndex = -1;
        const meta = document.createElement("div");
        meta.className = "message-meta";
        const sender = document.createElement("span");
        sender.textContent = message.sender_display_name;
        sender.title = "@" + message.sender + " · #" + message.sender_id;
        const time = document.createElement("time");
        time.dateTime = message.created_at;
        time.textContent = formatTime(message.created_at);
        meta.append(sender, time);
        if (message.recalled_at) {
            const tombstone = document.createElement("p");
            tombstone.className = "message-recalled";
            tombstone.textContent = recalledLabel;
            row.append(meta, tombstone);
            return row;
        }
        const reply = document.createElement("button");
        reply.type = "button";
        reply.className = "text-button message-reply";
        reply.textContent = "回复";
        reply.setAttribute("aria-label", "回复 " + message.sender_display_name + " 的消息");
        reply.addEventListener("click", () => {
            saveDraft(current, { text: text.value, reply: {
                id: message.id,
                sender: message.sender_display_name,
            } });
            renderDraft(current);
            text.focus();
        });
        meta.append(reply);
        if (message.sender_id === account.id) {
            const revoke = document.createElement("button");
            revoke.type = "button";
            revoke.className = "text-button message-recall";
            revoke.textContent = "撤回";
            revoke.addEventListener("click", async () => {
                if (!window.confirm("撤回这条消息？会话中的人将看到撤回提示。")) return;
                revoke.disabled = true;
                try {
                    await request(current.threadPath + "/messages/" + message.id + "/recall", "POST");
                    if (conversation === current) refreshRecalls(current);
                    refreshSummaries();
                } catch (error) {
                    if (conversation !== current) return;
                    if (error.status === 401) onExpired();
                    else showFeedback("撤回失败，请稍后重试。");
                } finally {
                    revoke.disabled = false;
                }
            });
            meta.append(revoke);
        }
        if (message.client_message_id) {
            const delivery = document.createElement("span");
            delivery.className = "outbox-state";
            delivery.textContent = "已发送";
            meta.append(delivery);
        }
        row.append(meta);
        if (message.reply_to_id) {
            const quote = document.createElement("button");
            quote.type = "button";
            quote.className = "message-quote";
            quote.textContent = message.reply_sender_display_name + " · " +
                (message.reply_recalled_at ? recalledLabel : message.reply_text);
            quote.addEventListener("click", () => jumpTo(current, message.reply_to_id));
            row.append(quote);
        }
        const body = document.createElement("p");
        body.className = "message-body";
        body.textContent = message.text;
        row.append(body);
        return row;
    }

    function renderOutbox(current) {
        const entries = outbox.list(current.key);
        pendingList.hidden = entries.length === 0;
        empty.hidden = current.items.size > 0 || entries.length > 0;
        pendingList.replaceChildren(...entries.map((entry) => {
            const row = document.createElement("li");
            row.className = "message own-message outbox-message";
            row.dataset.state = entry.status;
            const meta = document.createElement("div");
            meta.className = "message-meta";
            const label = document.createElement("span");
            label.className = "outbox-state";
            label.textContent = entry.status === "sending" ? "发送中…" : entry.error || "发送失败或结果未确认";
            meta.append(label);
            if (entry.status === "failed") {
                const retry = document.createElement("button");
                retry.type = "button";
                retry.className = "text-button";
                retry.textContent = "重试";
                retry.disabled = sending.has(current.key) || current.unavailable;
                retry.addEventListener("click", () => transmit(current, entry));
                const discard = document.createElement("button");
                discard.type = "button";
                discard.className = "text-button";
                discard.textContent = "移除";
                discard.addEventListener("click", () => {
                    outbox.remove(entry.payload.client_message_id);
                    renderOutbox(current);
                });
                meta.append(retry, discard);
            }
            const body = document.createElement("p");
            body.className = "message-body";
            body.textContent = entry.payload.text;
            row.append(meta, body);
            return row;
        }));
    }

    older.addEventListener("click", async () => {
        const current = conversation;
        if (!current?.cursor || current.loadingOlder || current.jumping) return;
        const cursor = current.cursor;
        const generation = current.generation;
        current.loadingOlder = true;
        updateControls();
        try {
            const page = await request(current.path + "?before=" + cursor);
            if (conversation !== current || current.generation !== generation || current.cursor !== cursor || current.jumping) return;
            current.cursor = page.messages[0]?.id;
            current.hasMore = page.has_more;
            const previousHeight = history.scrollHeight;
            const previousTop = history.scrollTop;
            if (mergeMessages(current, page.messages)) {
                renderMessages(current, false);
                history.scrollTop = previousTop + history.scrollHeight - previousHeight;
            }
        } catch (error) {
            if (conversation !== current) return;
            if (error.status === 401) onExpired();
            else showFeedback("暂时无法加载更早的消息。");
        } finally {
            current.loadingOlder = false;
            if (conversation === current) updateControls();
        }
    });

    function closeSearch() {
        visibleSearch = undefined;
        searchPanel.hidden = true;
        searchToggle.setAttribute("aria-expanded", "false");
        searchForm.reset();
        searchResults.replaceChildren();
        searchStatus.textContent = "";
        moreResults.hidden = true;
    }

    searchToggle.addEventListener("click", () => {
        if (!searchPanel.hidden) return closeSearch();
        searchPanel.hidden = false;
        searchToggle.setAttribute("aria-expanded", "true");
        searchInput.focus();
    });
    searchForm.addEventListener("submit", (event) => {
        event.preventDefault();
        const keyword = searchInput.value.trim();
        if (!keyword || [...keyword].length > 80) {
            visibleSearch = undefined;
            searchResults.replaceChildren();
            moreResults.hidden = true;
            searchStatus.textContent = "输入 1–80 个字符。";
            return;
        }
        const search = { conversation, keyword };
        visibleSearch = search;
        searchResults.replaceChildren();
        searchMessages(search);
    });
    moreResults.addEventListener("click", () => searchMessages(visibleSearch));

    async function searchMessages(search) {
        if (!search || search.loading) return;
        search.loading = true;
        moreResults.hidden = true;
        searchStatus.textContent = "正在搜索…";
        const params = new URLSearchParams({ q: search.keyword });
        if (search.before) params.set("before", search.before);
        try {
            const page = await request(search.conversation.threadPath + "/search?" + params);
            if (visibleSearch !== search) return;
            search.before = page.messages[0]?.id;
            for (const message of page.messages.reverse()) {
                if (search.conversation.recalled.has(message.id)) continue;
                const row = document.createElement("li");
                row.dataset.messageId = message.id;
                const excerpt = [...message.text].slice(0, 160).join("");
                row.append(makeContactButton(excerpt, message.sender_display_name + " · " + formatTime(message.created_at),
                    () => jumpTo(search.conversation, message.id)));
                searchResults.append(row);
            }
            searchStatus.textContent = searchResults.children.length ? "" : "没有匹配的消息。";
            moreResults.hidden = !page.has_more;
        } catch (error) {
            if (visibleSearch !== search) return;
            if (error.status === 401) onExpired();
            else {
                searchStatus.textContent = "暂时无法搜索消息。";
                moreResults.hidden = !search.before;
            }
        } finally {
            search.loading = false;
        }
    }

    async function jumpTo(current, id) {
        if (conversation !== current || current.jumping) return;
        closeSearch();
        const row = current.rows.get(id);
        if (row) {
            row.scrollIntoView({ block: "center" });
            row.focus({ preventScroll: true });
            return;
        }
        current.jumping = true;
        try {
            const page = await request(current.threadPath + "/at/" + id);
            if (conversation !== current) return;
            current.generation++;
            current.anchor = id;
            current.cursor = page.messages[0]?.id;
            current.hasMore = page.has_more;
            current.items.clear();
            current.rows.clear();
            messages.replaceChildren();
            mergeMessages(current, page.messages);
            renderMessages(current, true);
            current.rows.get(id)?.focus({ preventScroll: true });
        } catch (error) {
            if (conversation !== current) return;
            if (error.status === 401) onExpired();
            else showFeedback("暂时无法定位这条消息。");
        } finally {
            current.jumping = false;
            if (conversation === current) {
                updateControls();
                if (!current.anchor) refreshMessages(current);
            }
        }
    }

    function openLatest() {
        const current = conversation;
        if (!current?.anchor) return;
        current.generation++;
        current.anchor = undefined;
        current.latestId = undefined;
        current.cursor = undefined;
        current.hasMore = false;
        current.ready = false;
        current.items.clear();
        current.rows.clear();
        messages.replaceChildren();
        empty.hidden = false;
        empty.textContent = "正在加载消息…";
        updateControls();
        refreshMessages(current);
        heading.focus();
    }
    returnLatest.addEventListener("click", openLatest);

    text.addEventListener("input", () => {
        if (conversation) saveDraft(conversation, { ...draftFor(conversation), text: text.value });
    });
    byId("clear-reply").addEventListener("click", () => {
        saveDraft(conversation, { text: text.value, reply: null });
        renderDraft(conversation);
        text.focus();
    });
    text.addEventListener("keydown", (event) => {
        if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
            event.preventDefault();
            composer.requestSubmit();
        }
    });

    composer.addEventListener("submit", (event) => {
        event.preventDefault();
        const current = conversation;
        if (!current?.ready || current.unavailable || sending.has(current.key)) return;
        const draft = draftFor(current);
        const body = text.value.trim();
        if (!body || [...body].length > 2000) return showFeedback("消息须为 1–2000 个字符。");
        const payload = { text: body };
        if (draft.reply) payload.reply_to_id = draft.reply.id;
        const entry = outbox.add(current.key, payload);
        saveDraft(current, { text: "", reply: null });
        renderDraft(current);
        transmit(current, entry);
    });

    async function transmit(current, entry) {
        if (conversation !== current || current.unavailable || !outbox.has(entry) || sending.has(current.key)) return;
        const profile = account;
        const id = entry.payload.client_message_id;
        sending.set(current.key, id);
        entry.status = "sending";
        showFeedback();
        if (current.anchor) openLatest();
        renderOutbox(current);
        history.scrollTop = history.scrollHeight;
        updateControls();
        try {
            const message = await request(current.path, "POST", entry.payload, { signal: AbortSignal.timeout(12000) });
            if (account !== profile) return;
            if (conversation?.key === current.key) {
                if (!conversation.anchor && !conversation.jumping) {
                    mergeMessages(conversation, [message]);
                    renderMessages(conversation, true);
                }
            }
            outbox.remove(id);
            sync(current.key);
        } catch (error) {
            if (account !== profile) return;
            if (error.status === 401) onExpired();
            else if (outbox.has(entry)) {
                entry.status = "failed";
                entry.error = error.status === 400 ? "发送失败，请检查引用消息。" :
                    error.status === 404 ? "发送失败，会话已不可访问。" : "发送失败或结果未确认";
            }
        } finally {
            if (account === profile) {
                if (sending.get(current.key) === id) sending.delete(current.key);
                if (conversation?.key === current.key) {
                    renderOutbox(conversation);
                    updateControls();
                }
            }
        }
    }

    return { start, stop };
}
