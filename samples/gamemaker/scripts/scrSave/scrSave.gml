function save_game(_file) {
    var _map = ds_map_create();
    _map[? "coins"] = oHero.coins;
    ds_map_secure_save(_map, _file);
    ds_map_destroy(_map);
}

function buy(_price) {
    if (oHero.coins > _price) {
        oHero.coins -= _price;
        return true;
    }
    return false;
}
