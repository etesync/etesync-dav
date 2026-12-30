"""The management web UI, driven through a real browser."""

import base64
import re

from playwright.sync_api import BrowserContext, Page, expect

from .conftest import wait_for


def login(page: Page, dav, account):
    page.goto(f"{dav.url}/.web/login/")
    page.get_by_label("Username").fill(account.username)
    page.get_by_label("Account Password").fill(account.password)
    page.get_by_role("button", name="Login").click()
    expect(page.get_by_role("heading", name=f"Welcome {account.username}!")).to_be_visible()


def basic_auth(username, password):
    return "Basic " + base64.b64encode(f"{username}:{password}".encode()).decode()


def collection_link(page: Page, name):
    """The DAV link next to a collection on the collection list."""
    return page.get_by_role("listitem").filter(has_text=name).get_by_role("link", name="[link]")


def test_empty_instance_offers_to_add_an_account(page: Page, dav):
    page.goto(f"{dav.url}/.web/")
    expect(page).to_have_url(re.compile(r"/\.web/add/$"))
    expect(page.get_by_label("Account Password")).to_be_visible()


def test_login_page_links_to_adding_an_account(page: Page, dav, account):
    dav.add(account)
    page.goto(f"{dav.url}/.web/")
    expect(page).to_have_url(re.compile(r"/\.web/login/$"))
    page.get_by_role("link", name="add a new account").click()
    expect(page).to_have_url(re.compile(r"/\.web/add/$"))


def test_add_account(page: Page, dav, account_with_data):
    account = account_with_data
    page.goto(f"{dav.url}/.web/add/")
    page.get_by_label("Username").fill(account.username)
    page.get_by_label("Account Password").fill(account.password)
    page.locator("#send_button").click()
    expect(page.get_by_role("heading", name=f"Welcome {account.username}!")).to_be_visible()
    assert account.username in dav.manage("list").split()


def test_add_account_wrong_password(page: Page, dav, account):
    page.goto(f"{dav.url}/.web/add/")
    page.get_by_label("Username").fill(account.username)
    page.get_by_label("Account Password").fill("not the password")
    page.locator("#send_button").click()
    expect(page.locator(".alert-danger")).to_be_visible()
    assert account.username not in dav.manage("list").split()


def test_account_added_from_the_cli_can_log_in(page: Page, dav, account):
    page.goto(f"{dav.url}/.web/")
    dav.add(account)
    login(page, dav, account)


def test_login_wrong_password(page: Page, dav, account):
    dav.add(account)
    page.goto(f"{dav.url}/.web/login/")
    page.get_by_label("Username").fill(account.username)
    page.get_by_label("Account Password").fill("not the password")
    page.get_by_role("button", name="Login").click()
    expect(page.locator(".alert-danger")).to_be_visible()
    expect(page.get_by_role("heading", name=re.compile("Welcome"))).to_have_count(0)


def test_account_page_shows_dav_credentials(page: Page, context: BrowserContext, dav, account):
    dav_password = dav.add(account)
    login(page, dav, account)
    expect(page.get_by_text(f"Username: {account.username}")).to_be_visible()
    expect(page.locator("code")).to_have_text(re.compile(rf"/{account.username}/$"))
    # The password is only handed out through the clipboard.
    expect(page.get_by_text(dav_password)).to_have_count(0)
    context.grant_permissions(["clipboard-read", "clipboard-write"], origin=dav.url)
    page.get_by_role("button", name="Copy Password").click()
    assert page.evaluate("navigator.clipboard.readText()") == dav_password


def test_collection_list(page: Page, dav, account_with_data):
    account = account_with_data
    dav.add(account)
    login(page, dav, account)
    page.get_by_role("link", name="collection list").click()
    for heading, name in (("Address Books", "Friends"), ("Calendars", "Work"), ("Tasks", "Chores")):
        expect(page.get_by_role("heading", name=heading)).to_be_visible()
        link = collection_link(page, name)
        expect(link).to_have_attribute("href", f"/{account.username}/{account.collections[name]}/")


def download(page: Page, context: BrowserContext, account, dav_password, name):
    context.set_http_credentials({"username": account.username, "password": dav_password})
    with page.expect_download() as info:
        collection_link(page, name).click()
    return info.value


def test_download_address_book(page: Page, context: BrowserContext, dav, account_with_data):
    account = account_with_data
    dav_password = dav.add(account)
    login(page, dav, account)
    page.get_by_role("link", name="collection list").click()
    downloaded = download(page, context, account, dav_password, "Friends")
    assert downloaded.suggested_filename.endswith(".vcf")
    content = open(downloaded.path()).read()
    assert content.count("BEGIN:VCARD") == 2, content
    assert "FN:Ada Lovelace" in content
    assert "EMAIL:ada@example.com" in content
    assert "FN:Alan Turing" in content


def test_download_calendar(page: Page, context: BrowserContext, dav, account_with_data):
    account = account_with_data
    dav_password = dav.add(account)
    login(page, dav, account)
    page.get_by_role("link", name="collection list").click()
    downloaded = download(page, context, account, dav_password, "Work")
    assert downloaded.suggested_filename.endswith(".ics")
    content = open(downloaded.path()).read()
    assert content.count("BEGIN:VEVENT") == 1, content
    assert "SUMMARY:Quarterly planning" in content


def test_download_reflects_dav_changes(page: Page, context: BrowserContext, dav, account_with_data):
    """A contact added over DAV shows up in the next download from the web UI."""
    account = account_with_data
    dav_password = dav.add(account)
    login(page, dav, account)
    page.get_by_role("link", name="collection list").click()
    href = collection_link(page, "Friends").get_attribute("href")
    card = "BEGIN:VCARD\r\nVERSION:3.0\r\nUID:grace\r\nFN:Grace Hopper\r\nN:Hopper;Grace;;;\r\nEND:VCARD\r\n"
    resp = context.request.put(
        f"{dav.url}{href}grace.vcf",
        data=card,
        headers={
            "Content-Type": "text/vcard",
            "Authorization": basic_auth(account.username, dav_password),
        },
    )
    assert resp.status == 201, resp.text()
    content = open(download(page, context, account, dav_password, "Friends").path()).read()
    assert content.count("BEGIN:VCARD") == 3, content
    assert "FN:Grace Hopper" in content


def test_collection_list_needs_login(page: Page, dav, account):
    dav.add(account)
    page.goto(f"{dav.url}/.web/user/{account.username}")
    expect(page).to_have_url(re.compile(r"/\.web/login/"))


def test_cannot_see_another_users_collections(page: Page, dav, account, other_account):
    other_account.add_collection("etebase.vcard", "Secret contacts")
    dav.add(account)
    dav.add(other_account)
    login(page, dav, account)
    page.goto(f"{dav.url}/.web/user/{other_account.username}")
    expect(page).to_have_url(re.compile(rf"/\.web/user/{account.username}$"))
    expect(page.get_by_text("Secret contacts")).to_have_count(0)


def test_logout(page: Page, dav, account):
    dav.add(account)
    login(page, dav, account)
    page.get_by_role("button", name="Logout").click()
    expect(page).to_have_url(re.compile(r"/\.web/login/"))
    page.goto(f"{dav.url}/.web/")
    expect(page).to_have_url(re.compile(r"/\.web/login/"))


def test_dav_works_with_the_shown_credentials(page: Page, context: BrowserContext, dav, account_with_data):
    """The server URL and password the account page gives work in a DAV client."""
    account = account_with_data
    dav.add(account)
    login(page, dav, account)
    context.grant_permissions(["clipboard-read", "clipboard-write"], origin=dav.url)
    page.get_by_role("button", name="Copy Password").click()
    password = page.evaluate("navigator.clipboard.readText()")
    path = page.locator("code").inner_text().split("localhost:37358", 1)[1]
    body = '<?xml version="1.0"?><propfind xmlns="DAV:"><prop><displayname/></prop></propfind>'

    def listed():
        resp = context.request.fetch(
            dav.url + path,
            method="PROPFIND",
            data=body,
            headers={
                "Depth": "1",
                "Content-Type": "application/xml",
                "Authorization": basic_auth(account.username, password),
            },
        )
        return resp.status == 207 and all(name in resp.text() for name in ("Friends", "Work", "Chores"))

    wait_for(listed, message="the collections over DAV")


def test_collection_list_links_back(page: Page, dav, account):
    dav.add(account)
    login(page, dav, account)
    page.get_by_role("link", name="collection list").click()
    page.get_by_role("link", name="Back to the account").click()
    expect(page.get_by_role("heading", name=f"Welcome {account.username}!")).to_be_visible()


def test_remove_account(page: Page, dav, account):
    dav.add(account)
    login(page, dav, account)
    page.once("dialog", lambda dialog: dialog.dismiss())
    page.get_by_role("button", name="Remove Account").click()
    expect(page.get_by_role("heading", name=f"Welcome {account.username}!")).to_be_visible()
    assert account.username in dav.manage("list").split()

    page.once("dialog", lambda dialog: dialog.accept())
    page.get_by_role("button", name="Remove Account").click()
    expect(page).to_have_url(re.compile(r"/\.web/add/$"))
    assert account.username not in dav.manage("list").split()
