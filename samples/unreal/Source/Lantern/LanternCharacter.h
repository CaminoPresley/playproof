#pragma once

#include "CoreMinimal.h"
#include "GameFramework/Character.h"
#include "LanternCharacter.generated.h"

class UPointLightComponent;
class ALanternDoor;

DECLARE_DYNAMIC_MULTICAST_DELEGATE_OneParam(FOnOilChanged, float, Oil);

UCLASS()
class LANTERN_API ALanternCharacter : public ACharacter
{
	GENERATED_BODY()

public:
	ALanternCharacter();

	virtual void BeginPlay() override;
	virtual void Tick(float DeltaSeconds) override;
	virtual void EndPlay(const EEndPlayReason::Type Reason) override;

	UFUNCTION(Server, Reliable)
	void ServerAddOil(float Amount);

	UFUNCTION(BlueprintCallable, Category = "Lantern")
	void OpenDoor(ALanternDoor* Door);

	UPROPERTY(BlueprintAssignable)
	FOnOilChanged OnOilChanged;

protected:
	UPROPERTY(VisibleAnywhere, meta = (AllowPrivateAccess = "true"))
	TObjectPtr<UPointLightComponent> Light;

	// The door we looked at last.
	ALanternDoor* LastDoor;

	UPROPERTY(Replicated)
	float Oil = 100.f;

	TWeakObjectPtr<AActor> Target;
	FTimerHandle FlickerTimer;
};
