var _h = keyboard_check(vk_right) - keyboard_check(vk_left);
var _v = keyboard_check(vk_down) - keyboard_check(vk_up);
x += _h * spd;
y += _v * spd;

near = ds_list_create();
collision_circle_list(x, y, 48, oCoin, false, true, near, false);

instance_create_layer(x, y, "Effects", oDust);

if (keyboard_check_pressed(vk_space)) {
    instance_create_layer(x, y, "Bullets", oBullet);
}

show_debug_message("hero at " + string(x));

if (hp <= 0) {
    room_goto(rmGameOver);
    instance_create_layer(0, 0, "Instances", oScoreBoard);
}
