#include "LanternCharacter.h"
#include "Async/Async.h"
#include "Components/PointLightComponent.h"
#include "Kismet/GameplayStatics.h"
#include "LanternDoor.h"
#include "Net/UnrealNetwork.h"
#include "TimerManager.h"

ALanternCharacter::ALanternCharacter()
{
	PrimaryActorTick.bCanEverTick = true;
	Light = CreateDefaultSubobject<UPointLightComponent>(TEXT("Light"));
	Light->SetupAttachment(RootComponent);
}

void ALanternCharacter::BeginPlay()
{
	Super::BeginPlay();
	GetWorldTimerManager().SetTimer(FlickerTimer, [this]() { Light->SetIntensity(FMath::FRandRange(900.f, 1100.f)); }, 0.1f, true);
	FCoreDelegates::ApplicationWillDeactivateDelegate.AddRaw(this, &ALanternCharacter::UnPossessed);

	AsyncTask(ENamedThreads::AnyBackgroundThreadNormalTask, [this]()
	{
		const float Found = FMath::Sqrt(2.f);
		GetWorld()->SpawnActor<AActor>(AActor::StaticClass(), FTransform::Identity);
	});
}

void ALanternCharacter::EndPlay(const EEndPlayReason::Type Reason)
{
	GetWorldTimerManager().ClearTimer(FlickerTimer);
}

void ALanternCharacter::Tick(float DeltaSeconds)
{
	Super::Tick(DeltaSeconds);

	Oil = FMath::Max(0.f, Oil - 2.f * DeltaSeconds);

	TArray<AActor*> Doors;
	UGameplayStatics::GetAllActorsOfClass(this, ALanternDoor::StaticClass(), Doors);

	AddActorWorldOffset(FVector(0.f, 0.f, 0.5f));

	UE_LOG(LogTemp, Warning, TEXT("Oil %f"), Oil);

	if (Target.IsValid())
	{
		SetActorRotation((Target->GetActorLocation() - GetActorLocation()).Rotation());
	}
}

void ALanternCharacter::ServerAddOil_Implementation(float Amount)
{
	Oil += Amount;
	OnOilChanged.Broadcast(Oil);
}

void ALanternCharacter::OpenDoor(ALanternDoor* Door)
{
	APlayerController* Player = Cast<APlayerController>(GetController());
	if (!Player)
	{
		return;
	}
	DisableInput(Player);
	if (Oil < 10.f)
	{
		return;
	}
	LastDoor = Door;
	Door->Open();
	EnableInput(Player);
}

void ALanternCharacter::GetLifetimeReplicatedProps(TArray<FLifetimeProperty>& Out) const
{
	Super::GetLifetimeReplicatedProps(Out);
	DOREPLIFETIME(ALanternCharacter, Oil);
}
