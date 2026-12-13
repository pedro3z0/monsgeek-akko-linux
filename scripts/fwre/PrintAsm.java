import ghidra.app.script.GhidraScript;
import ghidra.program.model.listing.*;
import ghidra.program.model.address.Address;
import java.io.BufferedReader;
import java.io.FileReader;

public class PrintAsm extends GhidraScript {
    @Override
    public void run() throws Exception {
        BufferedReader r = new BufferedReader(new FileReader("/tmp/fwre/addrs.txt"));
        String line;
        Listing listing = currentProgram.getListing();
        while ((line = r.readLine()) != null) {
            String[] p = line.trim().split("\\s+");
            if (p.length < 2) continue;
            long startVal = Long.parseLong(p[1].replace("0x", ""), 16) & ~1L;
            long endVal = (p.length > 2) ? Long.parseLong(p[2].replace("0x", ""), 16) & ~1L : (startVal + 0x100);
            Address start = currentProgram.getAddressFactory().getDefaultAddressSpace().getAddress(startVal);
            Address end = currentProgram.getAddressFactory().getDefaultAddressSpace().getAddress(endVal);
            println("====== " + p[0] + " [" + start + " - " + end + "] ======");
            InstructionIterator iter = listing.getInstructions(start, true);
            while (iter.hasNext()) {
                Instruction instr = iter.next();
                if (instr.getAddress().compareTo(end) >= 0) break;
                println(String.format("0x%08X:  %-10s %s", 
                    instr.getAddress().getOffset(), instr.getMnemonicString(), instr.toString()));
            }
        }
        r.close();
    }
}
