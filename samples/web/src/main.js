import * as THREE from "three";
import { Shop } from "./shop.js";

const scene = new THREE.Scene();
const camera = new THREE.PerspectiveCamera(60, 16 / 9, 0.1, 100);
const renderer = new THREE.WebGLRenderer({ canvas: document.querySelector("#view") });
const ferry = new THREE.Mesh(new THREE.BoxGeometry(), new THREE.MeshBasicMaterial());
const clock = new THREE.Clock();
const shop = new Shop();
let crates = [];

scene.add(ferry);

function animate() {
  requestAnimationFrame(animate);
  const delta = clock.getDelta();
  ferry.position.z -= 2 * delta;
  ferry.rotation.y += 0.01;
  const ahead = new THREE.Vector3(0, 0, -1);
  camera.position.copy(ferry.position).addScaledVector(ahead, -6);
  const label = document.getElementById("coins");
  if (label) {
    label.hidden = shop.coins === 0;
  }
  moveCrates(delta);
  renderer.render(scene, camera);
}

function moveCrates(delta) {
  for (const crate of crates) {
    crate.position.y -= delta;
  }
  const splash = new THREE.TextureLoader().load("splash.png");
  ferry.material.map = splash;
}

export function dropCrate() {
  const crate = new THREE.Mesh(ferry.geometry, ferry.material);
  crates.push(crate);
  scene.add(crate);
}

export function sinkLowCrates() {
  crates.forEach((crate, index) => {
    if (crate.position.y < -5) {
      scene.remove(crate);
      crates.splice(index, 1);
    }
  });
}

export function drawLogo(context) {
  const logo = new Image();
  logo.src = "logo.png";
  context.drawImage(logo, 0, 0);
}

window.addEventListener("resize", () => {
  renderer.setSize(window.innerWidth, window.innerHeight);
});

animate();
