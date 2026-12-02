export function createChatSocial(request, onExpired, { openGroup, openDirect, onGroupChanged, onGroupLeft }) {
    const groupForm = document.getElementById("group-form");
    const searchForm = document.getElementById("chat-search-form");
    const searchInput = document.getElementById("chat-search");
    const searchStatus = document.getElementById("search-status");
    const results = document.getElementById("search-results");
    const details = document.getElementById("group-details");
    const memberStatus = document.getElementById("member-status");
    const memberList = document.getElementById("member-list");
    const renameButton = document.getElementById("show-rename-group");
    const renameForm = document.getElementById("rename-group-form");
    const leaveButton = document.getElementById("leave-group");
    const groupNotice = document.getElementById("group-notice");
    const inviteButton = document.getElementById("invite-member");
    const requestList = document.getElementById("request-list");
    const requestsEmpty = document.getElementById("requests-empty");
    const friendsEmpty = document.getElementById("friends-empty");
    const showGroupForm = document.getElementById("show-group-form");
    const inviteHint = document.getElementById("invite-hint");
    const friendList = document.getElementById("friend-list");
    const friendCount = document.getElementById("friend-count");
    const notice = document.getElementById("social-notice");
    const friendToast = document.getElementById("friend-toast");
    let account;
    let selectedGroup;
    let selectedPeer;
    let inviting = false;
    let memberRequest;
    let memberSnapshot;
    let currentRefresh;
    let friendSnapshot;
    let searchVersion;
    let searchTimer;
    let friendToastTimer;
    let matches;
    let friendStates = new Map();

    function start(profile) {
        account = profile;
        refresh();
        search();
    }

    function stop() {
        account = undefined;
        clearTimeout(searchTimer);
        clearTimeout(friendToastTimer);
        friendToast.textContent = "";
        friendSnapshot = undefined;
        friendList.replaceChildren();
        requestList.replaceChildren();
        friendCount.hidden = true;
        resetGroupForm();
        searchForm.reset();
        matches = undefined;
        friendStates.clear();
        results.replaceChildren();
        searchStatus.textContent = "";
        showNotice(notice);
        select(null);
    }

    function showFriendToast() {
        clearTimeout(friendToastTimer);
        friendToast.textContent = "已发送好友申请";
        friendToastTimer = setTimeout(() => {
            friendToast.textContent = "";
        }, 3500);
    }

    function select(group, peer) {
        selectedGroup = group;
        selectedPeer = peer;
        setInviting(false);
        memberRequest = undefined;
        memberSnapshot = undefined;
        memberList.replaceChildren();
        memberStatus.textContent = "";
        closeRename();
        showNotice(groupNotice);
        syncGroupControls();
        highlight();
    }


    function syncGroupControls() {
        const owner = Boolean(selectedGroup && selectedGroup.owner_id === account?.id);
        inviteButton.hidden = !owner;
        renameButton.hidden = !owner;
        leaveButton.hidden = !selectedGroup;
        leaveButton.textContent = owner ? "退群说明" : "退出群聊";
        if (!owner) closeRename();
    }

    function closeRename() {
        renameForm.hidden = true;
        renameButton.setAttribute("aria-expanded", "false");
        renameForm.reset();
    }

    function updateGroup(group) {
        if (selectedGroup?.id !== group.id) return;
        const roleChanged = selectedGroup.owner_id !== group.owner_id;
        const renamed = selectedGroup.name !== group.name;
        if (!roleChanged && !renamed) return;
        selectedGroup = group;
        syncGroupControls();
        if (inviting) setInviting(group.owner_id === account?.id);
        if (roleChanged) {
            memberSnapshot = undefined;
            memberList.replaceChildren();
            refreshMembers(true);
        }
    }

    renameButton.addEventListener("click", () => {
        if (!renameForm.hidden) return closeRename();
        renameForm.hidden = false;
        renameButton.setAttribute("aria-expanded", "true");
        renameForm.elements.name.value = selectedGroup.name;
        renameForm.elements.name.focus();
    });
    renameForm.addEventListener("submit", (event) => {
        event.preventDefault();
        const group = selectedGroup;
        if (!group) return;
        const name = renameForm.elements.name.value.trim();
        if (!name || [...name].length > 80) return showNotice(groupNotice, "群名需要 1–80 个字符。", true);
        change(() => request("/api/chat/groups/" + group.id, "PATCH", { name }), groupNotice, (updated) => {
            closeRename();
            onGroupChanged(updated);
            showNotice(groupNotice, "群名已更新。");
        }, event.submitter, group);
    });
    leaveButton.addEventListener("click", () => {
        const group = selectedGroup;
        if (!group) return;
        if (group.owner_id === account?.id) return showNotice(groupNotice, "群主需先将群主身份转让给另一位成员。", true);
        if (!window.confirm("退出「" + group.name + "」？再次加入需要群主邀请。")) return;
        change(() => request("/api/chat/groups/" + group.id + "/membership", "DELETE"),
            groupNotice, () => onGroupLeft(group), leaveButton, group);
    });

    function memberActions(user, group) {
        const actions = document.createElement("div");
        actions.className = "member-actions";
        const transfer = makeButton("转让群主", "text-button", () => {
            if (!window.confirm("将「" + group.name + "」的群主转让给 " + user.display_name + "？")) return;
            change(() => request("/api/chat/groups/" + group.id + "/owner", "PUT", { user_id: user.id }),
                groupNotice, (updated) => {
                    onGroupChanged(updated);
                    showNotice(groupNotice, "群主已转让。");
                }, transfer, group);
        });
        const remove = makeButton("移出群聊", "text-button danger-action", () => {
            if (!window.confirm("将 " + user.display_name + " 移出「" + group.name + "」？")) return;
            change(() => request("/api/chat/groups/" + group.id + "/members/" + user.id, "DELETE"),
                groupNotice, () => {
                    refreshMembers(true);
                    showNotice(groupNotice, "该成员已移出群聊。");
                }, remove, group);
        });
        transfer.setAttribute("aria-label", "转让群主给 " + user.display_name);
        remove.setAttribute("aria-label", "移出群聊：" + user.display_name);
        actions.append(transfer, remove);
        return actions;
    }

    function setInviting(value) {
        inviting = value && selectedGroup?.owner_id === account?.id;
        inviteHint.hidden = !inviting;
        inviteHint.textContent = inviting ? `邀请用户加入 ${selectedGroup.name} (#${selectedGroup.id})` : "";
        renderSearch();
    }

    function resetGroupForm() {
        groupForm.reset();
        groupForm.hidden = true;
        showGroupForm.setAttribute("aria-expanded", "false");
    }

    showGroupForm.addEventListener("click", () => {
        groupForm.hidden = !groupForm.hidden;
        showGroupForm.setAttribute("aria-expanded", String(!groupForm.hidden));
        if (!groupForm.hidden) groupForm.elements.name.focus();
    });

    async function refreshMembers(force = false) {
        const profile = account;
        const group = selectedGroup;
        if (!profile || !group || details.hidden || (memberRequest && !force)) return;
        const pending = Symbol();
        memberRequest = pending;
        if (!memberSnapshot) memberStatus.textContent = "正在加载群成员…";
        try {
            const members = await request(`/api/chat/groups/${group.id}/members`);
            if (memberRequest !== pending || account !== profile) return;
            const snapshot = JSON.stringify([group.owner_id, members]);
            if (snapshot !== memberSnapshot) {
                memberSnapshot = snapshot;
                memberList.replaceChildren(...members.map((user) => {
                    const item = document.createElement("li");
                    const identity = [userIdentity(user)];
                    if (user.id === group.owner_id) identity.push("群主");
                    if (user.id === profile.id) {
                        item.className = "member-self";
                        item.textContent = user.display_name;
                        identity.push("你");
                        const meta = document.createElement("small");
                        meta.className = "contact-detail";
                        meta.textContent = identity.join(" · ");
                        item.append(meta);
                    } else {
                        item.append(makeContactButton(user.display_name, identity.join(" · "), () => openDirect(user)));
                        if (group.owner_id === profile.id) item.append(memberActions(user, group));
                    }
                    return item;
                }));
            }
            memberStatus.textContent = `${members.length} 位成员`;
        } catch (error) {
            if (memberRequest !== pending || account !== profile) return;
            if (error.status === 401) onExpired();
            else {
                memberList.replaceChildren();
                memberSnapshot = undefined;
                memberStatus.textContent = error.status === 404 ? "无法访问该群聊。" : "暂时无法加载群成员。";
            }
        } finally {
            if (memberRequest === pending) memberRequest = undefined;
        }
    }

    function highlight() {
        for (const button of friendList.querySelectorAll("button[data-user-id]")) {
            button.setAttribute("aria-pressed", String(button.dataset.userId === String(selectedPeer?.id)));
        }
    }

    async function refresh() {
        const profile = account;
        if (!profile) return;
        const refreshId = Symbol();
        currentRefresh = refreshId;
        try {
            const friends = await request("/api/chat/friends");
            if (account !== profile || currentRefresh !== refreshId) return;

            const newFriendSnapshot = JSON.stringify(friends);
            if (newFriendSnapshot !== friendSnapshot) {
                friendSnapshot = newFriendSnapshot;
                friendStates = new Map(friends.map((friend) => [friend.id, friend.status]));
                const incoming = friends.filter((friend) => friend.status === "incoming").length;
                friendCount.hidden = !incoming;
                friendCount.textContent = incoming;
                friendCount.setAttribute("aria-label", `${incoming} 条新好友申请`);
                const accepted = friends.filter((friend) => friend.status === "accepted");
                const requests = friends.filter((friend) => friend.status !== "accepted");
                friendList.replaceChildren(...accepted.map(friendRow));
                requestList.replaceChildren(...requests.map(friendRow));
                friendsEmpty.hidden = accepted.length > 0;
                requestsEmpty.hidden = requests.length > 0;
                highlight();
                renderSearch();
            }
        } catch (error) {
            if (account === profile && error.status === 401) onExpired();
        }
    }

    function friendRow(friend) {
        const item = document.createElement("li");
        const button = makeContactButton(friend.display_name, userIdentity(friend), () => openDirect(friend));
        button.dataset.userId = friend.id;
        item.append(button);
        if (friend.status !== "accepted") {
            item.className = "friend-request";
            if (friend.status === "incoming") {
                const actions = document.createElement("div");
                actions.className = "friend-actions";
                const action = (verb) => change(
                    () => request(`/api/chat/friends/${encodeURIComponent(friend.username)}/${verb}`, "POST"),
                    notice,
                );
                actions.append(makeButton("接受", "text-button", () => action("accept")));
                actions.append(makeButton("拒绝", "text-button", () => action("decline")));
                item.append(actions);
            } else {
                const state = document.createElement("span");
                state.className = "hint";
                state.textContent = "等待接受";
                item.append(state);
            }
        }
        return item;
    }

    async function search() {
        clearTimeout(searchTimer);
        const profile = account;
        if (!profile) return;
        const version = Symbol();
        searchVersion = version;
        const keyword = searchInput.value.trim();
        matches = undefined;
        results.replaceChildren();
        if (!keyword) {
            searchStatus.textContent = "输入昵称、用户名、群名，或用 # 加编号精确查找。";
            return;
        }
        if ([...keyword].length > 80) {
            searchStatus.textContent = "搜索内容最多 80 个字符。";
            return;
        }
        searchStatus.textContent = "正在搜索…";
        try {
            const found = await request(`/api/chat/search?${new URLSearchParams({ q: keyword })}`);
            if (account !== profile || searchVersion !== version) return;
            matches = found;
            searchStatus.textContent = found.users.length || found.groups.length ? "" : "没有找到用户或群聊。";
            renderSearch();
        } catch (error) {
            if (account !== profile || searchVersion !== version) return;
            if (error.status === 401) onExpired();
            else searchStatus.textContent = "搜索失败，请重试。";
        }
    }

    function renderSearch() {
        if (!matches) return;
        results.replaceChildren();
        if (matches.users.length) {
            const title = document.createElement("h3");
            title.textContent = "用户";
            results.append(title, ...matches.users.map(userResult));
        }
        if (matches.groups.length) {
            const title = document.createElement("h3");
            title.textContent = "已加入的群聊";
            results.append(title, ...matches.groups.map((group) =>
                makeContactButton(group.name, `群聊 #${group.id}`, () => openGroup(group))));
        }
    }

    function userResult(user) {
        const row = document.createElement("div");
        row.className = "search-row";
        row.append(makeContactButton(user.display_name, userIdentity(user), () => openDirect(user)));
        const actions = document.createElement("div");
        actions.className = "search-actions";
        if (!friendStates.has(user.id)) {
            const add = makeButton("添加好友", "text-button", () => change(
                () => request("/api/chat/friends", "POST", { user_id: user.id }),
                notice,
                showFriendToast,
                add,
            ));
            actions.append(add);
        }
        const group = selectedGroup;
        if (inviting && group) {
            const invite = makeButton("邀请入群", "text-button", () => change(
                () => request(`/api/chat/groups/${group.id}/members`, "POST", { user_id: user.id }),
                notice,
                () => {
                    showNotice(notice, `已将 ${user.display_name} 加入群聊。`);
                    refreshMembers();
                },
                invite,
                group,
            ));
            actions.append(invite);
        }
        if (actions.children.length) row.append(actions);
        return row;
    }

    async function change(action, target, onSuccess, submitButton, group) {
        if (!account || submitButton?.disabled) return;
        const profile = account;
        if (submitButton) submitButton.disabled = true;
        showNotice(target);
        try {
            const result = await action();
            if (account !== profile || (group && selectedGroup?.id !== group.id)) return;
            onSuccess?.(result);
            await refresh();
        } catch (error) {
            if (account !== profile) return;
            if (error.status === 401) onExpired();
            else if (!group || selectedGroup?.id === group.id) {
                const message = { 400: "请检查输入内容。", 403: "只有群主可以执行此操作。", 404: "找不到对应的群聊、成员或申请。", 409: "群主需先转让身份后才能退群。" }[error.status];
                showNotice(target, message || "操作失败，请稍后重试。", true);
                await refresh();
            }
        } finally {
            if (submitButton) submitButton.disabled = false;
        }
    }

    groupForm.addEventListener("submit", (event) => {
        event.preventDefault();
        const name = groupForm.elements.name.value.trim();
        if (!name || [...name].length > 80) return showNotice(notice, "群名需要 1–80 个字符。", true);
        change(() => request("/api/chat/groups", "POST", { name }), notice, (group) => {
            resetGroupForm();
            openGroup(group);
        }, event.submitter);
    });

    searchForm.addEventListener("submit", (event) => {
        event.preventDefault();
        clearTimeout(searchTimer);
        search();
    });
    searchInput.addEventListener("input", () => {
        clearTimeout(searchTimer);
        searchVersion = undefined;
        searchTimer = setTimeout(search, 220);
    });

    return { start, stop, select, refresh, setInviting, refreshMembers, updateGroup };
}

function makeButton(label, className, onClick) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = className;
    button.textContent = label;
    button.addEventListener("click", onClick);
    return button;
}

function showNotice(element, message = "", isError = false) {
    element.textContent = message;
    element.dataset.error = String(isError);
}

export function userIdentity(user) {
    return `@${user.username} · #${user.id}`;
}

export function makeContactButton(label, detail, onClick) {
    const button = makeButton(label, "contact-button", onClick);
    const meta = document.createElement("small");
    meta.className = "contact-detail";
    meta.textContent = detail;
    button.append(meta);
    return button;
}
