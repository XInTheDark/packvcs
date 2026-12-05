// Adds a version menu to the published site. The list comes from versions.json at
// the site root, so the menu doesn't appear under `mdbook serve`.
(function () {
    "use strict";
    // `path_to_root` is set by mdBook. Each version is one folder below the site root.
    const book = new URL(path_to_root || "./", window.location.href);
    const site = new URL("../", book);
    const current = book.pathname.slice(site.pathname.length).replace(/\/$/, "");

    function choices(list) {
        const released = list.stable
            ? [["stable", `stable (${list.stable})`], ...list.versions.map((v) => [v, v])]
            : [];
        return [...released, ["dev", "dev"]];
    }

    // Stays on the same page if the other version has it.
    async function switchTo(version) {
        const page = window.location.pathname.slice(book.pathname.length);
        const home = new URL(`${version}/`, site);
        const same = new URL(page, home);
        const found = await fetch(same, { method: "HEAD" }).then((r) => r.ok, () => false);
        window.location.href = found ? same.href + window.location.hash : home.href;
    }

    function menu(list) {
        const select = document.createElement("select");
        select.className = "version-menu";
        select.setAttribute("aria-label", "Documentation version");
        for (const [value, label] of choices(list)) {
            select.add(new Option(label, value, false, value === current));
        }
        select.addEventListener("change", () => switchTo(select.value));
        return select;
    }

    async function show() {
        const bar = document.querySelector(".right-buttons");
        const response = await fetch(new URL("versions.json", site));
        if (bar && response.ok) {
            bar.prepend(menu(await response.json()));
        }
    }

    // Without the list there is nothing to switch between.
    show().catch(() => {});
})();
