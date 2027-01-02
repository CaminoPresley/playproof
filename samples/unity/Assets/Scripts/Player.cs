using System.Linq;
using UnityEngine;
using UnityEngine.UI;

public class Player : MonoBehaviour
{
    public static Player Current { get; private set; }

    [SerializeField] float speed = 6f;
    [SerializeField] float jumpForce = 7f;
    [SerializeField] Text coinLabel;
    [SerializeField] GameObject footprint;

    Rigidbody body;
    Animator animator;
    bool jumpPressed;
    float nextFootprint;
    int shownCoins = -1;

    void Awake()
    {
        Current = this;
        body = GetComponent<Rigidbody>();
        animator = GetComponent<Animator>();
    }

    void OnEnable()
    {
        GameEvents.CoinTaken += OnCoinTaken;
    }

    void OnDisable()
    {
        GameEvents.CoinTaken -= OnCoinTaken;
    }

    void Update()
    {
        if (Input.GetButtonDown("Jump"))
        {
            jumpPressed = true;
        }

        var enemy = GameObject.FindWithTag("Enemy");
        if (enemy != null)
        {
            animator.SetFloat("Danger", Danger(enemy.transform));
        }

        var nearest = Inventory.Shared.Items.Where(item => item.Glows).FirstOrDefault();
        animator.SetBool("Glow", nearest != null);

        if (shownCoins != Inventory.Shared.Coins)
        {
            shownCoins = Inventory.Shared.Coins;
            coinLabel.text = "Coins: " + shownCoins;
        }

        if (Time.time > nextFootprint)
        {
            nextFootprint = Time.time + 0.4f;
            Instantiate(footprint, transform.position, transform.rotation);
        }

        Turn();
    }

    void Turn()
    {
        transform.Rotate(0, Input.GetAxis("Mouse X") * 3f, 0);
        GetComponent<AudioSource>().pitch = 1 + body.linearVelocity.magnitude * 0.02f;
    }

    void FixedUpdate()
    {
        var wanted = new Vector3(Input.GetAxis("Horizontal"), 0, Input.GetAxis("Vertical")) * speed;
        body.linearVelocity = new Vector3(wanted.x, body.linearVelocity.y, wanted.z);
        if (jumpPressed)
        {
            jumpPressed = false;
            body.AddForce(Vector3.up * jumpForce, ForceMode.Impulse);
        }
        if (Input.GetKeyDown(KeyCode.LeftShift))
        {
            body.AddForce(transform.forward * 12f, ForceMode.Impulse);
        }
    }

    float Danger(Transform other)
    {
        return 1f / (1f + Vector3.Distance(transform.position, other.position));
    }

    void OnCoinTaken(int amount)
    {
        animator.SetTrigger("Happy");
    }
}
