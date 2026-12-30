import msgpack
from etebase import Account, Client, CollectionAccessLevel, FetchOptions

from etesync_dav import config

from . import db, models

COL_TYPES = ["etebase.vcard", "etebase.vevent", "etebase.vtodo"]


class StorageException(Exception):
    pass


class DoesNotExist(StorageException):
    pass


def msgpack_encode(content):
    return msgpack.packb(content, use_bin_type=True)


def msgpack_decode(content):
    return msgpack.unpackb(content, raw=False)


def batch(iterable, n=1):
    length = len(iterable)
    for ndx in range(0, length, n):
        yield iterable[ndx : min(ndx + n, length)]


def get_millis():
    import time

    return int(round(time.time() * 1000))


class Etebase:
    def __init__(self, username, stored_session, remote_url=None):
        client = Client("etesync-dav", remote_url)
        self.stored_session = stored_session
        self.etebase = Account.restore(client, stored_session, None)
        self.username = username

        db.init(
            config.ETEBASE_DATABASE_FILE,
            [models.Config, models.User, models.CollectionEntity, models.ItemEntity, models.HrefMapper],
        )
        with db.write():
            CURRENT_DB_VERSION = 1
            models.Config.get_or_create(defaults={"db_version": CURRENT_DB_VERSION})
            self.user, _ = models.User.get_or_create(username=self.username)

    def sync(self):
        self.sync_collection_list()
        for collection in self.list():
            self.sync_collection(collection.uid)

    def sync_collection_list(self):
        self.push_collection_list()

        col_mgr = self.etebase.get_collection_manager()
        stoken = models.User.get_by_id(self.user.id).stoken
        done = False

        while not done:
            col_list = col_mgr.list(COL_TYPES, FetchOptions().stoken(stoken))
            with db.write():
                for col in col_list.data:
                    collection = models.CollectionEntity.get_or_none(local_user=self.user, uid=col.uid)
                    if collection is None:
                        collection = models.CollectionEntity(local_user=self.user, uid=col.uid)
                    collection.eb_col = col_mgr.cache_save(col)
                    collection.stoken = col.stoken
                    collection.deleted = col.deleted
                    collection.save()

                for col_uid in col_list.removed_memberships:
                    models.CollectionEntity.update(deleted=True).where(
                        (models.CollectionEntity.local_user == self.user) & (models.CollectionEntity.uid == col_uid)
                    ).execute()

                done = col_list.done
                stoken = col_list.stoken
                models.User.update(stoken=stoken).where(models.User.id == self.user.id).execute()

    def _collection_list_dirty_get(self):
        return list(self.user.collections.where(models.CollectionEntity.dirty | models.CollectionEntity.new))

    def collection_list_is_dirty(self):
        return len(self._collection_list_dirty_get()) > 0

    def push_collection_list(self):
        col_mgr = self.etebase.get_collection_manager()

        for collection in self._collection_list_dirty_get():
            col = col_mgr.cache_load(collection.eb_col)
            if collection.deleted:
                col.delete()
            col_mgr.upload(col, None)

            with db.write():
                # Unless it was changed again while uploading: then it's still dirty.
                models.CollectionEntity.update(eb_col=col_mgr.cache_save(col), dirty=False, new=False).where(
                    (models.CollectionEntity.id == collection.id)
                    & (models.CollectionEntity.eb_col == collection.eb_col)
                ).execute()

    def sync_collection(self, uid):
        self.push_collection(uid)
        self.pull_collection(uid)

    def pull_collection(self, uid):
        col_mgr = self.etebase.get_collection_manager()
        cache_col = models.CollectionEntity.get(local_user=self.user, uid=uid)
        if cache_col.stoken == cache_col.local_stoken:
            return

        col = col_mgr.cache_load(cache_col.eb_col)
        item_mgr = col_mgr.get_item_manager(col)
        stoken = cache_col.local_stoken
        done = False

        while not done:
            item_list = item_mgr.list(FetchOptions().stoken(stoken))
            with db.write():
                for item in item_list.data:
                    meta = item.meta
                    # Skip malformed entries
                    if "name" not in meta:
                        continue

                    cache_item = models.ItemEntity.get_or_none(collection=cache_col, uid=meta["name"])
                    if cache_item is None:
                        cache_item = models.ItemEntity(collection=cache_col, uid=meta["name"])
                    cache_item.eb_item = item_mgr.cache_save(item)
                    cache_item.deleted = item.deleted
                    cache_item.save()

                done = item_list.done
                stoken = item_list.stoken
                models.CollectionEntity.update(local_stoken=stoken).where(
                    models.CollectionEntity.id == cache_col.id
                ).execute()

    def _collection_dirty_get(self, collection):
        return list(collection.items.where(models.ItemEntity.dirty | models.ItemEntity.new))

    def collection_is_dirty(self, uid):
        cache_col = models.CollectionEntity.get(local_user=self.user, uid=uid)
        return len(self._collection_dirty_get(cache_col)) > 0

    def push_collection(self, uid):
        CHUNK_PUSH = 30
        col_mgr = self.etebase.get_collection_manager()
        cache_col = models.CollectionEntity.get(local_user=self.user, uid=uid)
        col = col_mgr.cache_load(cache_col.eb_col)
        item_mgr = col_mgr.get_item_manager(col)

        for chunk in batch(self._collection_dirty_get(cache_col), CHUNK_PUSH):
            chunk_items = [item_mgr.cache_load(x.eb_item) for x in chunk]
            item_mgr.batch(chunk_items, None, None)
            with db.write():
                for cache_item, item in zip(chunk, chunk_items, strict=True):
                    # Unless it was changed again while uploading: then it's still dirty.
                    models.ItemEntity.update(eb_item=item_mgr.cache_save(item), dirty=False, new=False).where(
                        (models.ItemEntity.id == cache_item.id) & (models.ItemEntity.eb_item == cache_item.eb_item)
                    ).execute()

    # CRUD operations
    def list(self):
        col_mgr = self.etebase.get_collection_manager()
        return [
            Collection(col_mgr, cache_obj)
            for cache_obj in self.user.collections.where(~models.CollectionEntity.deleted)
        ]

    def get(self, uid):
        col_mgr = self.etebase.get_collection_manager()
        try:
            return Collection(
                col_mgr,
                self.user.collections.where(
                    (models.CollectionEntity.uid == uid) & ~models.CollectionEntity.deleted
                ).get(),
            )
        except models.CollectionEntity.DoesNotExist as e:
            raise DoesNotExist(e) from e

    def clear_user(self):
        with db.write():
            for col in self.user.collections:
                for item in col.items:
                    item.delete_instance()
                col.delete_instance()
            self.user.delete_instance()
            self.user = None
        # Without this the deleted rows would live on in the WAL file until the next checkpoint.
        db.database_proxy.execute_sql("PRAGMA wal_checkpoint(TRUNCATE)")


class Collection:
    def __init__(self, col_mgr, cache_col):
        self.col_mgr = col_mgr
        self.cache_col = cache_col
        self.col = col_mgr.cache_load(cache_col.eb_col)

    @property
    def uid(self):
        return self.col.uid

    @property
    def read_only(self):
        return self.col.access_level == CollectionAccessLevel.ReadOnly

    @property
    def stoken(self):
        return self.cache_col.local_stoken

    @property
    def col_type(self):
        return self.col.collection_type

    @property
    def meta(self):
        return self.col.meta

    def set_dav_meta(self, values, managed_keys):
        """Replace the meta keys in ``managed_keys`` with ``values``, keeping the rest."""
        old_meta = self.meta
        meta = {key: value for key, value in old_meta.items() if key not in managed_keys and key != "tag"}
        meta.update(values)
        # etebase requires a name
        if "name" not in meta and "name" in old_meta:
            meta["name"] = old_meta["name"]
        if meta == old_meta:
            return
        meta["mtime"] = get_millis()
        self.col.meta = meta
        self.cache_col.eb_col = self.col_mgr.cache_save(self.col)
        self.cache_col.dirty = True
        with db.write():
            self.cache_col.save(only=[models.CollectionEntity.eb_col, models.CollectionEntity.dirty])

    def delete(self):
        self.cache_col.deleted = True
        self.cache_col.dirty = True
        with db.write():
            self.cache_col.save(only=[models.CollectionEntity.deleted, models.CollectionEntity.dirty])

    # CRUD
    def create(self, vobject_item):
        item_mgr = self.col_mgr.get_item_manager(self.col)
        # Items are cached by UID, so a deleted item with the same UID gives up its row. Its
        # deletion must reach the server first: pulling it later would overwrite the new item.
        cache_item = self.cache_col.items.where(models.ItemEntity.uid == vobject_item.uid).get_or_none()
        if cache_item is not None and cache_item.dirty and not cache_item.new:
            old_item = item_mgr.cache_load(cache_item.eb_item)
            item_mgr.batch([old_item])
        item_meta = {"name": vobject_item.uid, "mtime": get_millis()}
        item = item_mgr.create(item_meta, vobject_item.serialize().encode())
        if cache_item is None:
            cache_item = models.ItemEntity(collection=self.cache_col, uid=vobject_item.uid)
        cache_item.eb_item = item_mgr.cache_save(item)
        cache_item.deleted = item.deleted
        cache_item.new = True
        return Item(item_mgr, cache_item)

    def get(self, uid):
        item_mgr = self.col_mgr.get_item_manager(self.col)
        try:
            return Item(
                item_mgr,
                self.cache_col.items.where((models.ItemEntity.uid == uid) & ~models.ItemEntity.deleted).get(),
            )
        except models.ItemEntity.DoesNotExist:
            return None

    def list(self):
        item_mgr = self.col_mgr.get_item_manager(self.col)
        return [Item(item_mgr, cache_item) for cache_item in self.cache_col.items.where(~models.ItemEntity.deleted)]


class Item:
    def __init__(self, item_mgr, cache_item):
        self.item_mgr = item_mgr
        self.cache_item = cache_item
        self.item = item_mgr.cache_load(cache_item.eb_item)

    @property
    def uid(self):
        return self.meta["name"]

    # FIXME: cache
    @property
    def meta(self):
        return self.item.meta

    @meta.setter
    def meta(self, meta):
        self.item.meta = meta

    # FIXME: cache
    @property
    def content(self):
        return self.item.content.decode()

    @property
    def etag(self):
        return self.item.etag

    @content.setter
    def content(self, content):
        self.item.content = content.encode()

    def delete(self):
        self.item.delete()
        self.cache_item.deleted = True
        self.save()

    def save(self):
        item_meta = self.meta
        item_meta["mtime"] = get_millis()
        self.meta = item_meta
        self.cache_item.eb_item = self.item_mgr.cache_save(self.item)
        self.cache_item.dirty = True
        with db.write():
            self.cache_item.save()
