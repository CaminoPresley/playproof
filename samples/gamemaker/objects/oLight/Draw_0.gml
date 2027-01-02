surface_set_target(light);
draw_clear_alpha(c_black, 0.7);
draw_circle(x, y, 60, false);
surface_reset_target();
draw_surface(light, 0, 0);
