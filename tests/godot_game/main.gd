extends Node2D
# Draws something new every frame, for the benchmark to measure.

var turn := 0.0


func _process(delta: float) -> void:
	turn += delta
	queue_redraw()


func _draw() -> void:
	draw_circle(Vector2(300 + 200 * cos(turn), 300 + 200 * sin(turn)), 40, Color.ORANGE)
