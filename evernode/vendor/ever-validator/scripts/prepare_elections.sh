#!/usr/bin/env bash
# shellcheck disable=SC2031,SC2119,SC2155
# shellcheck source=./env.sh

# Copyright (C) 2019-2025 EverX

# Disclaimer
##################################################################################################################
# Your use of this script/function indicates your acceptance of the following terms. 
# The author(s) of this script/function shall not be held liable for any damage that its use may cause to your systems. 
# This script/function is provided 'AS IS', without warranty of any kind. 
# The entire risk as to the quality and performance of the script/function is with you. 
# Should the script/function prove defective, you assume the cost of all necessary servicing, repair, or correction.
# In no event will the author(s) be liable for any damages whatsoever including, but not limited to, 
# loss of business profits, business interruption, loss of business information, 
# or other pecuniary loss arising out of the use or inability to use the script/function. 
# This script/function, including any modifications and derivatives, is licensed to you under the terms of the GPL-3.0 license. 
# You are free to modify, distribute, and convey this script/function and its derivatives under the same license, 
# provided that you also make the source code available under GPL-3.0. 
# This disclaimer does not intend to restrict the rights granted by the GPL-3.0 license, 
# including but not limited to the rights to use, modify, and distribute the script/function and its derivatives.
# The author(s) reserve the right to change this disclaimer at any time.
##################################################################################################################

###################
declare -ir TIMEDIFF_MAX=20
declare -ir SLEEP_TIMEOUT=20
###################
readonly DePoolTik_Payload="te6ccgEBAQEABgAACCiAmCM="
readonly DePoolReplenish_Payload='te6ccgEBAQEABgAACGhEx+s='
declare -ir NANOSTAKE=$((1 * 1000000000))
declare -ir TOPUP_THRESHOLD=1920000000 # 1.92 tokens
###################

echo
echo "################################ Prepare elections script ######################################"
SelfScriptName=$(basename "$0")
echo "--- INFO: ${SelfScriptName} BEGIN $(date +%s) / $(date  +'%F %T %Z')"
SCRIPT_DIR=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)
source "${SCRIPT_DIR}/env.sh"
#================================================================
# Set atomic lock
LOCK_FILE="${ELECTIONS_WORK_DIR}/${SelfScriptName}.lock"
# Get file descriptor for lock
exec 200>"$LOCK_FILE"
# Try to get lock
if ! flock -n 200; then
    printf "\e[31;1m%b\e[0m\n" "###-ERROR(${SelfScriptName} line $LINENO): Script already running. Exiting..."
    exit 1
fi
# Release lock on exit
trap 'flock -u 200' EXIT
#================================================================
source "${SCRIPT_DIR}/functions.shinc"


if [[ $NODE_ROLE != "validator" ]];then
    echo "###-WARNING(${SelfScriptName} line $LINENO): NODE_ROLE is not 'validator' ($NODE_ROLE). Will try to return stake only."
fi

[[ ! -d "${ELECTIONS_HISTORY_DIR}" ]] && mkdir -p "${ELECTIONS_HISTORY_DIR}"

#=================================================
echo -e "$(DispEnvInfo)"
echo
echo -e "$(Determine_Current_Network)"
echo

##############################################################################
#=================================================
# The node's own console is the only transport, so an unsynced or unreachable
# node refuses the attempt here, with the node's own numbers in the message.
Require_Node_Console "$TIMEDIFF_MAX" || exit 1

#=================================================
# Get elections ID
declare -i elections_id=$(Get_Current_Elections_ID)
echo "---INFO:      Election ID: $elections_id"
if [[ $elections_id -gt 0 ]];then
    CURR_ELECTIONS_DIR="${ELECTIONS_WORK_DIR}/${elections_id}"
    INPL_CURR_ELECTIONS_DIR="${INPL_ELECTIONS_WORK_DIR}/${elections_id}"
    [[ ! -d "${CURR_ELECTIONS_DIR}" ]] && mkdir -p "${CURR_ELECTIONS_DIR}" && chmod ugo+rw "${CURR_ELECTIONS_DIR}"
else
    # With no election open, the DePool and proxy top-ups below still write
    # their logs and messages: keep them in the node's elections directory,
    # which the host and the node's container both see, not in /.
    CURR_ELECTIONS_DIR="${ELECTIONS_WORK_DIR}"
    INPL_CURR_ELECTIONS_DIR="${INPL_ELECTIONS_WORK_DIR}"
fi
if [[ -f "${CURR_ELECTIONS_DIR}/${elections_id}_elector-confirmed-bid.txt" ]];then
    echo "---INFO: We have already participated in these elections: ($elections_id)"
    exit 1
fi

#=================================================
# Load addresses and set variables
Validator_addr="$(cat "${KEYS_DIR}/${VALIDATOR_NAME}.addr" 2>/dev/null|cat)"
Work_Chain=${Validator_addr%%:*}
if [[ -z $Validator_addr ]];then
    echo "###-ERROR(${SelfScriptName} line $LINENO): Can't find validator address! ${KEYS_DIR}/${VALIDATOR_NAME}.addr"
    exit 1
fi
if [[ ! -f ${SafeC_Wallet_ABI} ]];then
    echo "###-ERROR(${SelfScriptName} line $LINENO): ${SafeC_Wallet_ABI} NOT FOUND! Can't continue"
    exit 1
fi
# A failed read would show a balance of 0 and raise the alert below for nothing.
if ! Validator_Acc_Info="$(Get_Account_Info "${Validator_addr}")";then
    echo "###-ERROR(${SelfScriptName} line $LINENO): Cannot read the validator account ${Validator_addr}. Can't continue. Exit"
    exit 1
fi
declare -i Validator_Acc_LT=$(echo "$Validator_Acc_Info" | awk '{print $3}')
Val_Adrr_HEX=${Validator_addr##*:}

#================================================================
# Check validator account balance is not less than 2 tokens
ValAccBalanceNT=$(echo "$Validator_Acc_Info" | awk '{print $2}')
if [[ $ValAccBalanceNT -lt $((1000000000 * 2)) ]];then
    echo "###-ERROR(${SelfScriptName} line $LINENO): Validator account balance is less than 2 tokens: $ValAccBalanceNT. To continue, you need to top up the account at least 2 tokens"
    Send_msg_toTelBot "$VALIDATOR_NAME Server" \
        "$Tg_SOS_sign ###-ERROR(${SelfScriptName} line $LINENO): Validator account balance is less than 2 tokens: $ValAccBalanceNT. To continue, you need to top up the account at least 2 tokens" > /dev/null 2>&1
    exit 1
fi

#================================================================
# Get custodians info
if Custodians_Info=$(Get_Account_Custodians_Info "$Validator_addr");then
    read -r Total_Custodians Required_Signs <<< "$Custodians_Info"
    echo "---INFO: Total msig custodians: $Total_Custodians; Required signs: $Required_Signs"
else
    echo "###-ERROR(${SelfScriptName} line $LINENO): Cannot get custodians info for $Validator_addr"
    exit 1
fi

#=================================================
# Get number of local keys
# shellcheck disable=SC2207
MSIG_KEY_FILES_ARRAY=($(ls "${KEYS_DIR}/${VALIDATOR_NAME}"*.keys.json))
declare -i LocalKeysQty=${#MSIG_KEY_FILES_ARRAY[@]}
echo "---INFO: Local keys qty: $LocalKeysQty"
RemoteSign=false
if [[ $LocalKeysQty -lt $Required_Signs ]];then
    RemoteSign=true
    echo "+++-WARNING(${SelfScriptName} line $LINENO): You have only $LocalKeysQty keyfiles, but required $Required_Signs signatures. Assume that you have to sign transactions remotely."
fi

#=================================================
# Addresses and vars for DePool mode
if [[ "$STAKE_MODE" == "depool" ]];then
    Depool_Name=$1
    if [[ -z $Depool_Name ]];then
        Depool_Name="depool"
        Depool_addr=$(cat "${KEYS_DIR}/${Depool_Name}.addr")
        if [[ -z $Depool_addr ]];then
            echo "###-ERROR(${SelfScriptName} line $LINENO): Can't find DePool address file! ${KEYS_DIR}/${Depool_Name}.addr"
            exit 1
        fi
    else
        Depool_addr=$Depool_Name
        acc_fmt="$(echo "$Depool_addr" |  awk -F ':' '{print $2}')"
        [[ -z $acc_fmt ]] && Depool_addr=$(cat "${KEYS_DIR}/${Depool_Name}.addr")
    fi
    if [[ -z $Depool_addr ]];then
        echo "###-ERROR(${SelfScriptName} line $LINENO): Can't find DePool address file! ${KEYS_DIR}/${Depool_Name}.addr"
        exit 1
    fi
    
    dpc_addr=${Depool_addr##*:}
    dpc_wc=${Depool_addr%%:*}
    if [[ ${#dpc_addr} -ne 64 ]] || [[ ${dpc_wc} -ne 0 ]];then
        echo "###-ERROR(${SelfScriptName} line $LINENO): Wrong DePool address! ${Depool_addr}"
        exit 1
    fi
    Current_Depool_Info="$(Get_DP_Info "${Depool_addr}")"
    dp_proxy0=$(echo "$Current_Depool_Info" | jq -r ".proxies[0]")
    dp_proxy1=$(echo "$Current_Depool_Info" | jq -r ".proxies[1]")
    if [[ -z $dp_proxy0 ]] || [[ -z $dp_proxy1 ]];then
        echo "###-ERROR(${SelfScriptName} line $LINENO): Cannot find DePool proxies addresses for depool ${KEYS_DIR}/${Depool_Name}.addr"
        exit 1
    fi
fi

#=================================================
# Get Elector address, Elector type, and elector boc file in ${ELECTIONS_WORK_DIR}/${elector_addr##*:}.boc
if result=$(Get_Current_Elector_Type);then
    read -r elector_addr ELECTOR_TYPE <<< "$result"
else
    echoerr "###-ERROR(${SelfScriptName} line $LINENO): Cannot get Elector type!"
    echo "$result"
    exit 1
fi

# ===============================================================
# Get unsend transactins in validator contract
echo -e "\n--- INFO: Check unsend transactions in validator contract..."
# A failed read is not an empty list: the stop at a half-signed transaction
# below depends on it.
if ! Trans_List="$(Get_MSIG_Trans_List "${Validator_addr}")";then
    echo "###-ERROR(${SelfScriptName} line $LINENO): Cannot get transactions list from validator contract. Can't continue. Exit"
    exit 1
fi
declare -i Trans_QTY=$(echo "${Trans_List}" | jq -r ".transactions|length")
declare -i Exist_El_Trans_Qty=0
declare -i Exist_DP_Trans_Qty=0
declare -i Exist_Nom_Trans_Qty=0
declare -i Exist_Proxy0_Trans_Qty=0
declare -i Exist_Proxy1_Trans_Qty=0
if [[ ${Trans_QTY} -gt 0 ]];then
    Exist_El_Trans_Qty=$(echo "${Trans_List}" | jq -r "[.transactions[]|select(.dest == \"${elector_addr}\")]|length")
    if [[ "$STAKE_MODE" == "nominator" ]];then
        Exist_Nom_Trans_Qty=$(echo "${Trans_List}" | jq -r "[.transactions[]|select(.dest == \"${NOMINATOR_ADDR}\")]|length")
    fi
    if [[ "$STAKE_MODE" == "depool" ]];then
        Exist_DP_Trans_Qty=$(echo "${Trans_List}" | jq -r "[.transactions[]|select(.dest == \"${Depool_addr}\")]|length")
        Exist_Proxy0_Trans_Qty=$(echo "${Trans_List}" | jq -r "[.transactions[]|select(.dest == \"${dp_proxy0}\")]|length")
        Exist_Proxy1_Trans_Qty=$(echo "${Trans_List}" | jq -r "[.transactions[]|select(.dest == \"${dp_proxy1}\")]|length")
    fi
    echo "+++WARNING(${SelfScriptName} line $LINENO): You have unsigned transactions on the validator address!! Transactions: to elector: $Exist_El_Trans_Qty; To DePool: $Exist_DP_Trans_Qty"
    Send_msg_toTelBot "$VALIDATOR_NAME Server" \
        "${Tg_Warn_sign} WARNING($SelfScriptName line $LINENO): You have unsigned transactions on the validator address!! Transactions: to elector: $Exist_El_Trans_Qty; To DePool: $Exist_DP_Trans_Qty" > /dev/null 2>&1
fi
{
    date +'%F %T %Z'
    printf "Total transactions qty:      %s\n" "${Trans_QTY}"
    printf "To Elector transactions qty: %s\n" "${Exist_El_Trans_Qty}"
    printf "To DePool transactions qty:  %s\n" "${Exist_DP_Trans_Qty}"
    printf "To Proxy0 transactions qty:  %s\n" "${Exist_Proxy0_Trans_Qty}"
    printf "To Proxy1 transactions qty:  %s\n" "${Exist_Proxy1_Trans_Qty}"
    echo
} | tee -a "${VALIDATOR_LOG_DIR}/transactions.log"

# ===============================================================
# If you have unsigned transactions, you need to sign them and send them to the network
if [[ $Exist_El_Trans_Qty -gt 0 ]] && [[ "$STAKE_MODE" == "msig" ]];then
    echo -e "\n+++-WARNING(${SelfScriptName} line $LINENO): : You have unsigned transactions to Elector on the validator address!! Sign it first before continue!"
    Send_msg_toTelBot "$VALIDATOR_NAME Server" \
        "${Tg_Warn_sign} WARNING($SelfScriptName line $LINENO): You have unsigned transactions to Elector on the validator address!! Sign it first before continue!" > /dev/null 2>&1
    exit 3
fi
if [[ $Exist_Nom_Trans_Qty -gt 0 ]] && [[ "$STAKE_MODE" == "nominator" ]];then
    echo -e "\n+++-WARNING(${SelfScriptName} line $LINENO): : You have unsigned transactions to the nominator contract on the validator address!! Sign it first before continue!"
    Send_msg_toTelBot "$VALIDATOR_NAME Server" \
        "${Tg_Warn_sign} WARNING($SelfScriptName line $LINENO): You have unsigned transactions to the nominator contract on the validator address!! Sign it first before continue!" > /dev/null 2>&1
    exit 3
fi
if [[ $Exist_DP_Trans_Qty -gt 0 ]] && [[ "$STAKE_MODE" == "depool" ]];then
    echo -e "\n+++-WARNING(${SelfScriptName} line $LINENO): : You have unsigned transactions to DePool on the validator address!! Sign it first before continue!"
    Send_msg_toTelBot "$VALIDATOR_NAME Server" \
        "${Tg_Warn_sign} WARNING($SelfScriptName line $LINENO): You have unsigned transactions to DePool on the validator address!! Sign it first before continue!" > /dev/null 2>&1
    exit 4
fi

#===========================================================
# Check staking mode
################################################################################################
############### Recovery stake for msig staking mode ###########################################
################################################################################################
if [[ "$STAKE_MODE" == "msig" ]] || [[ "$STAKE_MODE" == "nominator" ]];then
    if [[ "$Work_Chain" != "-1" ]];then
        echo "###-ERROR(${SelfScriptName} line $LINENO): Staking mode: $STAKE_MODE; Validator address has to be in masterchain (-1:xx) !!!"
        exit 1
    fi

    # Solo staking stakes from the wallet, so the wallet is what the elector
    # owes and the recovery goes straight to the elector. A nominator
    # validator stakes from its contract, so the elector owes the contract and
    # the recovery is addressed to the contract, which forwards it. The wallet
    # only ever carries the instruction.
    Recover_Subject="$Validator_addr"
    Recover_Dest="$elector_addr"
    declare -i Recover_Value=1000000000
    if [[ "$STAKE_MODE" == "nominator" ]];then
        if [[ -z ${NOMINATOR_ADDR:-} ]];then
            echo "###-ERROR(${SelfScriptName} line $LINENO): Staking mode is nominator but NOMINATOR_ADDR is not set in env.sh."
            exit 1
        fi
        Recover_Subject="$NOMINATOR_ADDR"
        Recover_Dest="$NOMINATOR_ADDR"
        Recover_Value=$(( ${NOMINATOR_OP_FEE:-2000000000} ))
    fi

    echo "+++-WARNING(${SelfScriptName} line $LINENO): Staking mode is set to $STAKE_MODE. Preparation is recover stake only. Depool will not be ticked."
    if [[ $elections_id -eq 0 ]];then
        echo "###-ERROR(${SelfScriptName} line $LINENO):There is no elections now! Nothing to do!"
        exit 1
    else
        echo "${elections_id}; $(date +'%F %T %Z')" >> "${CURR_ELECTIONS_DIR}/${elections_id}.log"
    fi

    #=================================================
    # What the elector owes the staking account. A failed read counts as
    # nothing to recover; the next run reads it again.
    recover_amount=$(Elector_Owes "$Recover_Subject") || recover_amount=0
    echo "---INFO: recover_amount = ${recover_amount} nanotokens ( $((recover_amount/1000000000)) Tokens )"
    #=================================================
    # A nominator contract acts only on the hot wallet it names and silently
    # keeps what any other wallet sends it, so a recovery goes out only from
    # that wallet. Nothing is sent otherwise; the next run checks again.
    if [[ "$STAKE_MODE" == "nominator" ]] && [[ $recover_amount -gt 0 ]];then
        Hot_Wallet_Status=0
        Hot_Wallet_Says="$(Nominator_Hot_Wallet_Check "$NOMINATOR_ADDR" "$Validator_addr")" || Hot_Wallet_Status=$?
        if [[ $Hot_Wallet_Status -ne 0 ]];then
            echo "###-ERROR(${SelfScriptName} line $LINENO): ${Hot_Wallet_Says} No recovery was sent." \
                | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
            # An alert for what no later run changes: another wallet, or a
            # missing tools image.
            [[ $Hot_Wallet_Status -eq 1 || $Hot_Wallet_Status -eq 3 ]] && Send_msg_toTelBot "$VALIDATOR_NAME Server" \
                "$Tg_SOS_sign ###-ERROR: ${Hot_Wallet_Says}" > /dev/null 2>&1
            exit 1
        fi
    fi
    # =================================================
    # recover_amount=1
    if [ $recover_amount -gt 0 ]; then

        #=================================================
        # prepare recovery boc
        echo -n "---INFO: Prepare recovery request ..."
        if ! $CALL_CONS -c "recover_stake ${INPL_CURR_ELECTIONS_DIR}/recover-query.boc"; then
            echo "###-ERROR(${SelfScriptName} line $LINENO): Cannot create recover query payload!!! Can't continue."
            exit 1
        fi
        recover_query_payload=$(base64 "${CURR_ELECTIONS_DIR}/recover-query.boc" |tr -d '\n')
        if [[ -z $recover_query_payload ]];then
            echo "###-ERROR(${SelfScriptName} line $LINENO): Recover query payload is empty!!"
            exit 1
        fi

        LC_OUTPUT="$($CALL_CLI message --raw --output ${INPL_CURR_ELECTIONS_DIR}/recover-msg.boc \
        --sign "${INPL_KEYS_DIR}/${MSIG_KEY_FILES_ARRAY[0]##*/}" ${SIG_ID_OPTION} \
        --lifetime "$MSG_LIFETIME" \
        --abi "$INPL_SafeC_Wallet_ABI" \
        "$Validator_addr" submitTransaction \
        "{\"dest\":\"$Recover_Dest\",\"value\":$Recover_Value,\"bounce\":true,\"allBalance\":false,\"payload\":\"$recover_query_payload\"}" 2>&1)"

        if ! echo "$LC_OUTPUT" | grep -iq 'Message saved to file';then
            echo -e "\n----------------------------------------------\n$LC_OUTPUT\n----------------------------------------------\n"
            echo "###-ERROR(${SelfScriptName} line $LINENO): ever-cli CANNOT create boc file!!! Can't continue."
            exit 1
        fi
        echo "---INFO:  DONE"

        #=================================================
        # Send the recovery request and sign it through to execution.
        #
        # This is the solo-staking path, reached only with STAKE_MODE=msig.
        # It used the same positional identification and the same one-shot
        # verdict the DePool paths used to, so it gets the same treatment:
        # the request is identified by its content and this node's own key,
        # each signature is evidenced before the next is sent, and the effect
        # is the recovered stake arriving in the wallet.
        declare -i Recover_Deadline=$(( $(date +%s) + $(Signing_Window) ))
        read -r _ Recover_Balance_Before _ <<< "$(Get_Account_Info "${Recover_Subject}")"
        [[ $Recover_Balance_Before =~ ^[0-9]+$ ]] || Recover_Balance_Before=0
        New_Elect_Trans_ID=""
        if [[ ${Required_Signs} -gt 1 ]];then
            New_Elect_Trans_ID=$(Find_Matching_Pending_Trans "$Validator_addr" "$Recover_Dest" \
                "$Recover_Value" "$recover_query_payload" "${MSIG_KEY_FILES_ARRAY[0]}") || exit 1
            if [[ -n $New_Elect_Trans_ID ]];then
                echo "---INFO: Resuming the matching recovery request $New_Elect_Trans_ID already in the wallet."
            else
                Require_Queue_Space "$Validator_addr" "${MSIG_KEY_FILES_ARRAY[0]}" || exit 1
            fi
        fi
        if [[ -z $New_Elect_Trans_ID ]];then
            echo -n "---INFO: Send query to Elector... "
            if ! New_Elect_Trans_ID=$(Submit_And_Identify "$Validator_addr" "$Recover_Dest" \
                    "${INPL_CURR_ELECTIONS_DIR}/recover-msg.boc" "$Recover_Value" \
                    "$recover_query_payload" "${MSIG_KEY_FILES_ARRAY[0]}");then
                echo "###-ERROR(${SelfScriptName} line $LINENO): The stake recovery request was not accepted by the wallet, so nothing was signed and nothing was recovered." \
                    | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
                exit 1
            fi
            echo " DONE"
        fi
        if [[ -n $New_Elect_Trans_ID ]];then
            echo "---INFO: Made transaction ID: $New_Elect_Trans_ID" | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
            Recover_Expires_At="$(Trans_Expires_At "$Validator_addr" "$New_Elect_Trans_ID")"
            if [[ $Recover_Expires_At =~ ^[0-9]+$ ]] && [[ $((Recover_Expires_At - 5)) -lt $Recover_Deadline ]];then
                Recover_Deadline=$((Recover_Expires_At - 5))
            fi
            Sign_To_Execution "$Validator_addr" "$VALIDATOR_NAME" "$New_Elect_Trans_ID" \
                "$Recover_Deadline" "The stake recovery request"
            Recover_Sign_Status=$?
            if [[ $Recover_Sign_Status -eq 3 ]];then
                echo "+++WARNING(${SelfScriptName} line $LINENO): The stake recovery request $New_Elect_Trans_ID needs signatures no key on this node can give; sign it on the remaining custodians." \
                    | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
                exit 1
            fi
            if [[ $Recover_Sign_Status -ne 0 ]];then
                Send_msg_toTelBot "$VALIDATOR_NAME Server" "$Tg_SOS_sign ###-ERROR: Signing the stake recovery request FAILED!!!" > /dev/null 2>&1
                exit 1
            fi
        fi
        #=================================================
        # A signed wallet transaction is not a recovered stake: it has come
        # back once the elector owes the staking account less than before and
        # the account holds more than before the request.
        declare -i Recover_Now=$(date +%s)
        if [[ $Recover_Deadline -lt $((Recover_Now + ${EFFECT_MIN_WAIT:-10})) ]];then
            Recover_Deadline=$((Recover_Now + ${EFFECT_MIN_WAIT:-10}))
        fi
        if ! Await_Effect "The recovery of ${recover_amount} nanotokens" "$Recover_Deadline" \
                "${EFFECT_POLL_INTERVAL:-2}" Effect_Stake_Recovered "$Recover_Subject" \
                "$recover_amount" "$Recover_Balance_Before";then
            echo "###-ERROR(${SelfScriptName} line $LINENO): The recovered stake has not arrived in ${Recover_Subject}." \
                | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
            Send_msg_toTelBot "$VALIDATOR_NAME Server" "$Tg_SOS_sign ###-ERROR: Stake recovery did not arrive!!!" > /dev/null 2>&1
            exit 1
        fi
        echo "+++-INFO: The recovered stake has arrived in ${Recover_Subject}." | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
    else
        echo "--- INFO(${SelfScriptName} line $LINENO): Nothing to recover."
    fi
    echo
    echo "+++INFO: $SelfScriptName FINISHED $(date +%s) / $(date  +'%F %T %Z')"
    if [[ $NODE_ROLE != "validator" ]];then
        echo "+++-WARNING(${SelfScriptName} line $LINENO): NODE_ROLE is not 'validator' ($NODE_ROLE) in env.sh. Exit with error."
        echo "================================================================================================"
        exit 1
    fi
    echo "================================================================================================"
    exit 0
fi
################################################################################################
########## Continue to Tik depool ########
################################################################################################
# Continue to Tik depool
if [[ $elections_id -eq 0 ]];then
    echo "+++-WARN(${SelfScriptName} line $LINENO):There is no elections now! Just check balances and exit!"
else
    echo "${elections_id}; $(date +'%F %T %Z')" >> "${CURR_ELECTIONS_DIR}/${elections_id}.log"
fi

#=================================================
# Keep both proxies funded. Each carries a stake to the elector and brings it
# back. A frozen one can do neither, and the elector keeps an answer that
# bounces off it, so the run stops before the tick and so before the bid, and
# asks the elector for nothing (ELECT-8). Both are read and judged before either
# is touched, so each problem gets its own alarm. A balance is as of the proxy's
# last transaction, and the storage owed since is taken at its next one, so that
# is subtracted first.
Proxy_Stop=false
for Proxy_Index in 0 1; do
    Proxy_Var="dp_proxy${Proxy_Index}"
    Proxy_Addr="${!Proxy_Var}"
    # A failed read and an account that does not exist both print "None 0 0";
    # only the return code tells them apart.
    if Proxy_Info="$(Get_Account_Info "$Proxy_Addr")";then
        read -r Proxy_Status Proxy_Bal Proxy_Paid <<< "$Proxy_Info"
    else
        Proxy_Status="unread" Proxy_Bal=0 Proxy_Paid=0
    fi
    Proxy_Balances[Proxy_Index]=$Proxy_Bal
    Proxy_Paids[Proxy_Index]=$Proxy_Paid
    case $Proxy_Status in
        Active) ;;
        Frozen|None|Uninit)
            if [[ $Proxy_Status == "Frozen" ]];then
                Proxy_Banner=(
                    "PROXY ${Proxy_Index} OF THE DEPOOL IS FROZEN:" "${Proxy_Addr}"
                    "The DePool can neither send a stake through it nor recover one."
                    "Restore it now: send the proxy the state it had when it froze"
                    "(its code and data) with tokens to pay its storage debt. While it"
                    "stays frozen, the stake that goes through it is stuck and can be lost."
                    "Elections for this node stop until then.")
                Proxy_Error="is frozen; restore it before elections continue"
            else
                # Read without error, but without code: deleted by the chain, or
                # never deployed. Only the DePool's constructor deploys proxies.
                Proxy_Header="DOES NOT EXIST" Proxy_Error="does not exist and cannot be rebuilt"
                if [[ $Proxy_Status == "Uninit" ]];then
                    Proxy_Header="IS UNINIT" Proxy_Error="is uninit and cannot be rebuilt"
                fi
                Proxy_Banner=(
                    "PROXY ${Proxy_Index} OF THE DEPOOL ${Proxy_Header}:" "${Proxy_Addr}"
                    "The chain deleted it, or it was never deployed. It cannot be rebuilt:"
                    "only the DePool deploys its proxies, and only while it is deployed."
                    "The stake that goes through it cannot come back from the elector."
                    "Elections for this node stop.")
            fi
            printf "%b\n" "${BoldText}${RedBack}"
            printf '!!! %s\n' "${Proxy_Banner[@]}"
            printf "%b\n" "${NormText}"
            echo "###-ERROR(${SelfScriptName} line $LINENO): Proxy${Proxy_Index} ${Proxy_Addr} ${Proxy_Error}." | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
            Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
                "${Tg_SOS_sign} ERROR(${SelfScriptName} line $LINENO): Proxy${Proxy_Index} ${Proxy_Addr} ${Proxy_Error}; elections stopped." > /dev/null 2>&1
            Proxy_Stop=true
            ;;
        *)
            # Not read, or in no state a proxy should be in: it may be frozen.
            # The run stops the same way, and the next run reads it again (OP-8).
            if [[ $Proxy_Status == "unread" ]];then
                Proxy_Error="could not be read"
            else
                Proxy_Error="reads as ${Proxy_Status:-nothing}, not Active"
            fi
            echo "###-ERROR(${SelfScriptName} line $LINENO): Proxy${Proxy_Index} ${Proxy_Addr} ${Proxy_Error}; preparation stops before the tick." | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
            Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
                "${Tg_Error_sign} ERROR(${SelfScriptName} line $LINENO): Proxy${Proxy_Index} ${Proxy_Addr} ${Proxy_Error}; preparation stopped before the tick." > /dev/null 2>&1
            Proxy_Stop=true
            ;;
    esac
done
if $Proxy_Stop;then
    exit 1
fi
for Proxy_Index in 0 1; do
    Proxy_Var="dp_proxy${Proxy_Index}"
    Proxy_Addr="${!Proxy_Var}"
    Proxy_Bal=$(( Proxy_Balances[Proxy_Index] - $(Proxy_Storage_Owed "${Proxy_Paids[Proxy_Index]}") ))
    echo "---INFO(${SelfScriptName} line $LINENO): Proxy${Proxy_Index} holds $(awk '{print $1/1000000000}' <<< "$Proxy_Bal") tokens once it pays the storage it owes"
    [[ $Proxy_Bal -lt $TOPUP_THRESHOLD ]] || continue
    # top_app_account adds the storage it owes to the five tokens it gains.
    Proxy_Note="Proxy${Proxy_Index} holds less than $(awk '{print $1/1000000000}' <<< "$TOPUP_THRESHOLD") tokens; topping it up with 5 tokens plus the storage it owes from ${VALIDATOR_NAME} account"
    echo "+++-WARNING(${SelfScriptName} line $LINENO): ${Proxy_Note}" | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
    Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
        "${Tg_Warn_sign} WARNING(${SelfScriptName} line $LINENO): ${Proxy_Note}" > /dev/null 2>&1
    top_app_account "$Proxy_Addr" $((5 * 1000000000)) "${Validator_addr}" | tee -a "${CURR_ELECTIONS_DIR}/proxy${Proxy_Index}_topup.log"
    if [[ ${PIPESTATUS[0]} -ne 0 ]];then
        # One that owes more storage than it holds, by the estimate, could be
        # frozen by the DePool's next message: no tick until a run tops it up.
        # Short of that it still works: under its 1 token minimum it refuses the
        # DePool's request, which the DePool rolls back (ELECT-7).
        Proxy_Error="Cannot top up Proxy${Proxy_Index} from ${VALIDATOR_NAME} account"
        if [[ $Proxy_Bal -lt 0 ]];then
            Proxy_Error+="; it owes more storage than it holds, so preparation stops before the tick"
            Proxy_Stop=true
        fi
        echo "###-ERROR(${SelfScriptName} line $LINENO): ${Proxy_Error}" | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
        Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
            "${Tg_Error_sign} ERROR(${SelfScriptName} line $LINENO): ${Proxy_Error}" > /dev/null 2>&1
    fi
done
if $Proxy_Stop;then
    exit 1
fi

#=================================================
# Check DePool has enough balance to operate, and replenish if no
# ------------------------------------------------
# check depool contract status
echo -e "\n--- INFO: Check DePool contract status..."
echo "Depool address: $Depool_addr"
Depool_Info="$(Get_Account_Info "$Depool_addr")"
Depool_Acc_State=$(echo "$Depool_Info" |awk '{print $1}')
if [[ "$Depool_Acc_State" == "None" ]];then
    echo -e "${BoldText}${RedBack}###-ERROR(${SelfScriptName} line $LINENO): Depool Account does not exist! (no tokens, no code, nothing)${NormText}"
    echo
    exit 1
elif [[ "$Depool_Acc_State" == "Uninit" ]];then
    echo -e "${BoldText}${RedBack}###-ERROR(${SelfScriptName} line $LINENO): Depool Account does not deployed.${NormText}"
    echo "Has balance : $(echo "$Depool_Info" |awk '{print $2}')"
    echo
    exit 1
fi

# get info from DePool contract state
# The threshold is about the DePool's own funds. Its account balance also holds
# the stakes waiting in its rounds, so it stays far above the threshold however
# low the DePool's own funds run, while the contract stops its rounds once those
# fall under 10 tokens. getDePoolBalance is the account balance less the stakes.
if ! Get_DP_Self_Balance "$Depool_addr" >/dev/null || [[ ! $DP_balance_nT =~ ^-?[0-9]+$ ]];then
    echo "###-ERROR(${SelfScriptName} line $LINENO): Cannot read the DePool's own balance (getDePoolBalance)."
    exit 1
fi
Depool_Bal=$(( DP_balance_nT ))      # nanotokens
DP_balanceThreshold=$(( $(echo "$Current_Depool_Info"|jq -r '.balanceThreshold') - 3000000000))       # nanotokens
DP_Above_Thresh=$(( 10 * 1000000000))

# topup DePool if needed
if [[ $Depool_Bal -lt $DP_balanceThreshold ]];then
    # Calculate replenish amount
    Replenish_Amount=$(( DP_balanceThreshold - Depool_Bal + DP_Above_Thresh ))
    echo "+++-WARNING(${SelfScriptName} line $LINENO): DePool has balance less $((DP_balanceThreshold / 1000000000)) tokens!! I will topup it with $((Replenish_Amount / 1000000000)) tokens from ${VALIDATOR_NAME} account" | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
    Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
        "${Tg_Warn_sign} WARNING(${SelfScriptName} line $LINENO): DePool has balance less $((DP_balanceThreshold / 1000000000)) tokens!! I will topup it with $((Replenish_Amount / 1000000000)) tokens from ${VALIDATOR_NAME} account" > /dev/null 2>&1
    
    # Prepare replenish transaction
    ReplenishFile="${CURR_ELECTIONS_DIR}/depool_replenish.boc"
    INPL_ReplenishFile="${INPL_CURR_ELECTIONS_DIR}/depool_replenish.boc"
    
    # Make message for replenish DePool
    TC_OUTPUT="$($CALL_CLI message --raw --output "${INPL_ReplenishFile}" \
    --sign "${INPL_KEYS_DIR}/${MSIG_KEY_FILES_ARRAY[0]##*/}" ${SIG_ID_OPTION} \
    --lifetime "$MSG_LIFETIME" \
    --abi "$INPL_SafeC_Wallet_ABI" \
    "$Validator_addr" submitTransaction \
    "{\"dest\":\"$Depool_addr\",\"value\":$Replenish_Amount,\"bounce\":true,\"allBalance\":false,\"payload\":\"$DePoolReplenish_Payload\"}")"
    
    # Check if boc file created
    if [[ ! -f "${ReplenishFile}" ]];then
        echo "###-ERROR(${SelfScriptName} line $LINENO): Cannot create file ${ReplenishFile}"
        echo "TC_OUTPUT: $TC_OUTPUT"
        Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
            "${Tg_Error_sign} ERROR(${SelfScriptName} line $LINENO): Cannot create file ${ReplenishFile}" > /dev/null 2>&1
        exit 1
    fi

    # A sixth live transaction from this custodian would be rejected with 113
    # before tvm.accept(), leaving nothing on chain to explain itself.
    if [[ ${Required_Signs} -gt 1 ]];then
        Require_Queue_Space "$Validator_addr" "${MSIG_KEY_FILES_ARRAY[0]}" || exit 1
    fi

    # Send the top-up and find the transaction it created by its content and
    # this node's own key, as every other wallet operation here does: never by
    # counting, and never a transfer another custodian submitted.
    #
    # The reference code counted pending transactions to the DePool and asked
    # whether the count had *fallen* -- `Exist_DP_Trans_Qty -gt
    # New_DP_Trans_Qty` -- while a submit makes it rise. Worse, this block is
    # only reached when there are no pending DePool transactions at all, so
    # Exist_DP_Trans_Qty was always 0 and the test could never be true: the
    # top-up was submitted, never signed, and left a half-signed transfer in
    # the wallet. That transfer then made every later run exit at the unsigned-
    # transaction check above, so a DePool that dipped below its threshold
    # stopped the node bidding until someone cleared the wallet by hand.
    if ! DP_Trans_ID=$(Submit_And_Identify "$Validator_addr" "$Depool_addr" "${INPL_ReplenishFile}" \
            "$Replenish_Amount" "$DePoolReplenish_Payload" "${MSIG_KEY_FILES_ARRAY[0]}");then
        echo "###-ERROR(${SelfScriptName} line $LINENO): The DePool top-up was not accepted by the wallet, so nothing was signed and nothing was transferred." | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
        Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
            "${Tg_Error_sign} ERROR(${SelfScriptName} line $LINENO): The DePool top-up was not accepted by the wallet." > /dev/null 2>&1
        exit 1
    fi
    # Complete_And_Await signs it through. Signing is not the top-up: the
    # confirmation ends in an internal message the DePool can still refuse. Wait
    # for its balance to show the transfer, less the forward fee, and refuse to
    # continue without it -- running an election on a DePool below its threshold
    # is what this block exists to prevent. A multi-signature wallet's
    # transaction is confirmed by its id; a one-signature wallet has none, and
    # DP_Trans_ID is empty for it.
    if ! Complete_And_Await "$DP_Trans_ID" "$Validator_addr" "$VALIDATOR_NAME" \
            "The DePool top-up of $((Replenish_Amount / 1000000000)) tokens" \
            Effect_Self_Balance_At_Least "$Depool_addr" \
            "$(( Depool_Bal + Replenish_Amount - 1000000000 ))";then
        exit 1
    fi
fi

##############################################################################
################  Send TIK query to DePool ###################################
##############################################################################

if [[ ${elections_id} -eq 0 ]];then
    echo "---INFO(${SelfScriptName} line $LINENO): There is no elections now! Nothing to do!"
    exit 1
fi

#=================================================
# Check DePool is set to current elections already
Depool_Rounds_Info="$(Get_DP_Rounds "$Depool_addr")"
Curr_Rounds_Info="$(Rounds_Sorting_by_ID "$Depool_Rounds_Info")"
Curr_DP_Elec_ID=$(( $(echo "$Curr_Rounds_Info" |jq -r '.[1].supposedElectedAt'| xargs printf "%d\n") ))
if [[ $elections_id -eq $Curr_DP_Elec_ID ]];then
    echo "---INFO: DePool is already set to current elections ID $Curr_DP_Elec_ID."| tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
    exit 0
fi

#=================================================
# The tick waits while the elector holds the stake of the DePool's round that
# has ended (ELECT-10): a later run ticks once the elector has released it.
if ! Held_Round="$(DP_Held_Ended_Round "$Depool_Rounds_Info")";then
    echoerr "###-ERROR(${SelfScriptName} line $LINENO): Cannot read the DePool's rounds, the elector's past elections or the current validator set. The DePool is not ticked in this run."
    exit 1
fi
if [[ -n $Held_Round ]];then
    read -r Held_Elected Held_Until <<< "$Held_Round"
    echo "---INFO: The elector holds the stake of the DePool's round elected for $(TD_unix2human "$Held_Elected") until $(TD_unix2human "$Held_Until"). The DePool is ticked in a run after that." \
        | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
    exit 1
fi

#=================================================
# Check compute_returned_stake in elector contract for both proxies
echo -e "\n---INFO: Check compute_returned_stake in elector contract for both proxies..."
Proxy0_hex=$(echo "${dp_proxy0}" | cut -d ':' -f 2)
Proxy1_hex=$(echo "${dp_proxy1}" | cut -d ':' -f 2)
Proxy0_Recover_Amount=$($CALL_CLI -j runget --boc "${INPL_ELECTIONS_WORK_DIR}/${elector_addr##*:}.boc" compute_returned_stake "0x${Proxy0_hex}" 2>&1 | \
    jq -r '.value0')
Proxy1_Recover_Amount=$($CALL_CLI -j runget --boc "${INPL_ELECTIONS_WORK_DIR}/${elector_addr##*:}.boc" compute_returned_stake "0x${Proxy1_hex}" 2>&1 | \
    jq -r '.value0')
Proxy0_Recover_Amount=$((Proxy0_Recover_Amount))
Proxy1_Recover_Amount=$((Proxy1_Recover_Amount))
echo "   Proxy0 recover amount = ${Proxy0_Recover_Amount} nanotokens ( $((Proxy0_Recover_Amount/1000000000)) Tokens )"
echo "   Proxy1 recover amount = ${Proxy1_Recover_Amount} nanotokens ( $((Proxy1_Recover_Amount/1000000000)) Tokens )"
echo

#=================================================
# Make boc message to tik depool
LC_OUTPUT="$($CALL_CLI message --raw --output "${INPL_CURR_ELECTIONS_DIR}/tik-msg.boc" \
    --sign "${INPL_KEYS_DIR}/${MSIG_KEY_FILES_ARRAY[0]##*/}" ${SIG_ID_OPTION} \
    --lifetime "$MSG_LIFETIME" \
    --abi "${INPL_SafeC_Wallet_ABI}" \
    "$Validator_addr" submitTransaction \
    "{\"dest\":\"$Depool_addr\",\"value\":${NANOSTAKE},\"bounce\":true,\"allBalance\":false,\"payload\":\"$DePoolTik_Payload\"}")"
echo -e "\n--------------------------------------------------------------------------"
echo "$LC_OUTPUT"
echo -e "--------------------------------------------------------------------------\n"
# Check that the message is saved
if ! echo "${LC_OUTPUT}" | grep -iq 'Message saved to file'; then
    echoerr "###-ERROR(${SelfScriptName} line $LINENO): Failed to create boc file!!! Can't continue."
    exit 1
fi
Tik_Message_ID="$(echo "${LC_OUTPUT}" | grep 'MessageId' | awk '{print $2}')"
echo "+++-INFO(${SelfScriptName} line $LINENO): Tik message was created with ID: $Tik_Message_ID"

#=================================================
# Send the tik, sign it through to execution, then wait for the DePool to act
# on it.
#
# Send_Message counted the pending entries addressed to the DePool and returned
# the newest by position; every operation of every custodian targets that same
# address, so the signatures below could have gone to a transaction this node
# did not create. Identity is now the content plus our own submitting key.
declare -i Tik_Deadline=$(( $(date +%s) + $(Signing_Window) ))
New_Elect_Trans_ID=""
if [[ ${Required_Signs} -gt 1 ]];then
    New_Elect_Trans_ID=$(Find_Matching_Pending_Trans "$Validator_addr" "$Depool_addr" \
        "$NANOSTAKE" "$DePoolTik_Payload" "${MSIG_KEY_FILES_ARRAY[0]}") || exit 1
    if [[ -n $New_Elect_Trans_ID ]];then
        echo "---INFO: Resuming the matching tik transaction $New_Elect_Trans_ID already in the wallet."
    else
        # A sixth live transaction from this custodian is rejected before
        # tvm.accept() and so leaves nothing on chain to explain itself.
        Require_Queue_Space "$Validator_addr" "${MSIG_KEY_FILES_ARRAY[0]}" || exit 1
    fi
fi
if [[ -z $New_Elect_Trans_ID ]];then
    echo -n "---INFO: Send tik query to Depool... "
    if ! New_Elect_Trans_ID=$(Submit_And_Identify "$Validator_addr" "$Depool_addr" \
            "${INPL_CURR_ELECTIONS_DIR}/tik-msg.boc" "$NANOSTAKE" "$DePoolTik_Payload" \
            "${MSIG_KEY_FILES_ARRAY[0]}");then
        echo "###-ERROR(${SelfScriptName} line $LINENO): The tik was not accepted by the wallet, so the DePool was not ticked and nothing was signed." \
            | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
        exit 1
    fi
    echo " DONE"
    [[ -n $New_Elect_Trans_ID ]] && echo "+++-INFO: Made transaction ID: $New_Elect_Trans_ID"
fi

#=================================================
# Sign it through, one signature at a time, never past its own lifetime.
if [[ -n $New_Elect_Trans_ID ]];then
    Tik_Expires_At="$(Trans_Expires_At "$Validator_addr" "$New_Elect_Trans_ID")"
    if [[ $Tik_Expires_At =~ ^[0-9]+$ ]] && [[ $((Tik_Expires_At - 5)) -lt $Tik_Deadline ]];then
        Tik_Deadline=$((Tik_Expires_At - 5))
    fi
    if ! Sign_To_Execution "$Validator_addr" "$VALIDATOR_NAME" "$New_Elect_Trans_ID" \
            "$Tik_Deadline" "The DePool tik for elections $elections_id";then
        echo "###-ERROR(${SelfScriptName} line $LINENO): The DePool tik for elections $elections_id could not be signed through to execution." \
            | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
        Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
            "$Tg_SOS_sign ALARM!!! The DePool tik for elections $elections_id could not be signed." > /dev/null 2>&1
        exit 1
    fi
fi

#=================================================
# A signed wallet transaction is not a ticked DePool: wait until the DePool's
# own rounds show that it has entered this election.
declare -i Tik_Effect_Now=$(date +%s)
if [[ $Tik_Deadline -lt $((Tik_Effect_Now + ${MSG_LIFETIME:-60})) ]];then
    Tik_Deadline=$((Tik_Effect_Now + ${MSG_LIFETIME:-60}))
fi
if ! Await_Effect "The DePool entering elections $elections_id" "$Tik_Deadline" \
        "${EFFECT_POLL_INTERVAL:-2}" Effect_DePool_Set_For_Election "$Depool_addr" "$elections_id";then
    echo "###-ERROR(${SelfScriptName} line $LINENO): The DePool did not enter elections $elections_id." \
        | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
    Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
        "$Tg_SOS_sign ALARM!!! DePool DOES NOT CRANKED UP for elections $elections_id!!!" > /dev/null 2>&1
    exit 1
fi
echo "+++-INFO: The DePool is set for elections $elections_id." | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"

#=================================================





# for (( TryToSetEl=0; TryToSetEl <= 5; TryToSetEl++ )); do
#     echo -n "---INFO: Make boc message to tik depool ..."
#     if ! TICK_Transaction_ID=$(Make_Tik_BOC_file);then
#         echo "###-ERROR(${SelfScriptName} line $LINENO): Cannot create boc file for Tik DePool!!! Can't continue."
#         exit 1
#     fi

#     echo " DONE. Transaction ID: $TICK_Transaction_ID"
#     echo -n "---INFO: Send Tik query to DePool ..."
#     #################
#     Attempts_to_send=$(( $(Send_Tik | tail -n 1) ))
#     #################
#     echo " DONE"
#     [[ $Attempts_to_send -le 0 ]] && echo "###-=ERROR(${SelfScriptName} line $LINENO): ALARM!!! DePool DOES NOT CRANKED UP!!!" | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"

#     Depool_Rounds_Info="$(Get_DP_Rounds "$Depool_addr")"
#     Curr_Rounds_Info="$(Rounds_Sorting_by_ID "$Depool_Rounds_Info")"
#     Curr_DP_Elec_ID=$(( $(echo "$Curr_Rounds_Info" |jq -r '.[1].supposedElectedAt'| xargs printf "%d\n") ))

#     if [[ $elections_id -gt 0 ]];then
#         echo "---INFO: Checking DeePool is set to current elections..."| tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
#         echo "Elections ID in DePool: $Curr_DP_Elec_ID"| tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
#         [[ $elections_id -eq $Curr_DP_Elec_ID ]] && break
#         echo "+++-WARNING: Not set yet. Try #${TryToSetEl}..."| tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
#         sleep $SLEEP_TIMEOUT
#     else
#         break
#     fi 
# done

# if [[ $elections_id -ne $Curr_DP_Elec_ID ]] && [[ $elections_id -gt 0 ]]; then
#     echo "###-ERROR(${SelfScriptName} line $LINENO): Current elections ID from elector $elections_id ($(TD_unix2human "$elections_id")) is not equal elections ID from DP: $Curr_DP_Elec_ID ($(TD_unix2human "$Curr_DP_Elec_ID"))" \
#         | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
#     echo "---INFO: $SelfScriptName END $(date +%s) / $(date)"
#     date +"###-ERROR(${SelfScriptName} line $LINENO): %F %T %Z Tik DePool FALED!" | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
#     Send_msg_toTelBot "$VALIDATOR_NAME Server: DePool Tik:" \
#         "$Tg_SOS_sign ALARM!!! Current elections ID from elector $elections_id ($(TD_unix2human $elections_id)) is not equal elections ID from DePool: $Curr_DP_Elec_ID ($(TD_unix2human $Curr_DP_Elec_ID))" > /dev/null 2>&1
# else
#     echo "---INFO:      Election ID: $elections_id" | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
#     echo "Elections ID in DePool: $Curr_DP_Elec_ID" | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
#     date +"---INFO: %F %T %Z DePool is set for current elections." | tee -a "${CURR_ELECTIONS_DIR}/${elections_id}.log"
# fi
#         if [[ $NODE_ROLE != "validator" ]];then
#             echo "+++-WARNING(${SelfScriptName} line $LINENO): NODE_ROLE is not 'validator' ($NODE_ROLE) in env.sh. Exit with error."
#             exit 1
#         fi

echo "+++INFO: $SelfScriptName FINISHED $(date +%s) / $(date  +'%F %T %Z')"
    if [[ $NODE_ROLE != "validator" ]];then
        echo "+++-WARNING(${SelfScriptName} line $LINENO): NODE_ROLE is not 'validator' ($NODE_ROLE). Exit with error."
        echo "================================================================================================"
        exit 1
    fi
echo "================================================================================================"
exit 0
