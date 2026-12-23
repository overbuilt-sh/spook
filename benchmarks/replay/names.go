package main

import "net"

// serveNames answers every DNS question for an IPv4 address with ours, and
// says that there is nothing else.
func serveNames(address string) error {
	ip := net.ParseIP(address).To4()
	connection, err := net.ListenPacket("udp4", address+":53")
	if err != nil {
		return err
	}
	buffer := make([]byte, 1500)
	for {
		n, from, err := connection.ReadFrom(buffer)
		if err != nil {
			return err
		}
		if answer := answerName(buffer[:n], ip); answer != nil {
			_, _ = connection.WriteTo(answer, from)
		}
	}
}

// https://www.rfc-editor.org/rfc/rfc1035#section-4
func answerName(question []byte, ip net.IP) []byte {
	const header = 12
	end := header
	for end < len(question) && question[end] != 0 {
		end += int(question[end]) + 1
	}
	end += 5
	if len(question) < header || end > len(question) {
		return nil
	}
	isAddress := question[end-4] == 0 && question[end-3] == 1
	answer := append([]byte{question[0], question[1], 0x81, 0x80, 0, 1, 0, 0, 0, 0, 0, 0}, question[header:end]...)
	if isAddress {
		answer[7] = 1
		answer = append(answer, 0xc0, header, 0, 1, 0, 1, 0, 0, 0x0e, 0x10, 0, 4)
		answer = append(answer, ip...)
	}
	return answer
}
