extends Area2D

@export var speed := 420.0


func _physics_process(delta: float) -> void:
	position += transform.x * speed * delta


func _on_body_entered(body: Node2D) -> void:
	if body.has_method("hit"):
		body.hit(self, 1)
	await get_tree().create_timer(0.1).timeout
	if is_instance_valid(body):
		body.modulate = Color.WHITE
	queue_free()
