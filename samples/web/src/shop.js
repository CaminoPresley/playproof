export class Shop {
  coins = 10;
  items = [];
  open = false;

  async buy(item) {
    if (this.coins >= item.price) {
      await fetch("/buy", { method: "POST", body: item.id });
      this.coins -= item.price;
      this.items.push(item);
    }
  }

  async restockAll(names) {
    names.forEach(async (name) => {
      const reply = await fetch(`/stock/${name}`);
      this.items.push(await reply.json());
    });
    this.open = true;
  }

  async reload(names) {
    this.items = await Promise.all(names.map(async (name) => (await fetch(`/stock/${name}`)).json()));
  }

  loadGame(save) {
    this.coins = save.coins;
    for (const item of save.items) {
      this.items.push(item);
    }
  }

  total() {
    return this.items.reduce((sum, item) => sum - item.price, 0);
  }
}
